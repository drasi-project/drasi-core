// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The activation's worker: decoding, emission, pause, reconnection and the
//! DDL policy.

use super::*;

pub(super) struct Worker {
    /// The activation configuration (activation credentials applied).
    pub(super) config: MySqlConfig,
    pub(super) positional: bool,
    pub(super) profile: Profile,
    pub(super) scope: Scope,
    pub(super) schema: Arc<super::super::schema::Publication>,
    pub(super) server: String,
    pub(super) connection: Option<Connection>,
    pub(super) decoder: Binlog,
    /// Where the current decoder started, used when it has not completed a
    /// transaction yet.
    pub(super) start: StartPoint,
    pub(super) source: ComponentId,
    pub(super) binding: [u8; 32],
    pub(super) progress: Option<Box<dyn SourceProgressUpdates>>,
    pub(super) stream: StreamId,
    pub(super) sequence: Arc<AtomicU64>,
    pub(super) generation: u64,
    pub(super) confirmed: u64,
    /// Decoded envelopes not yet admitted by the host.
    pub(super) output: VecDeque<OutputEnvelope>,
    pub(super) pause: PauseGate,
    pub(super) reconnect_budget_ms: Arc<AtomicU64>,
    pub(super) status: Option<StatusSink>,
    /// Raw events read while paused, decoded on resume.
    pub(super) buffered: VecDeque<Bytes>,
    pub(super) buffered_bytes: usize,
}

impl Reconnect for Worker {
    fn pause_gate(&mut self) -> &mut PauseGate {
        &mut self.pause
    }

    fn is_transient(&self, error: &anyhow::Error) -> bool {
        errors::is_transient(error)
    }

    async fn disconnect(&mut self) {
        self.close_quietly().await;
    }

    async fn reopen(&mut self) -> Result<()> {
        Worker::reopen(self).await
    }

    fn report(&mut self, status: ReconnectStatus) {
        Worker::report(
            self,
            match status {
                ReconnectStatus::Reconnecting(error) => SourceStatus::Reconnecting(error),
                ReconnectStatus::Ready => SourceStatus::Ready,
            },
        );
    }
}

/// A failure reconnection could not cure (no budget, or the budget spent)
/// that a later activation may: transient, so reconciliation starts the
/// source again from its retained position. Permanent failures stay
/// unclassified here and keep their own kind.
fn retry_later(error: anyhow::Error) -> anyhow::Error {
    if errors::is_transient(&error) {
        anyhow::Error::new(drasi_contracts::ClassifiedError::new(
            drasi_contracts::FailureKind::Transient,
            error,
        ))
    } else {
        error
    }
}

/// Reads the next event within the dead-peer window.
pub(super) async fn read_live(
    connection: &mut Option<Connection>,
    window: Duration,
) -> Result<Bytes> {
    let connection = connection
        .as_mut()
        .context("MySQL replication connection is not open")?;
    match tokio::time::timeout(window, read_event(connection)).await {
        Ok(frame) => frame,
        Err(_) => Err(anyhow::Error::new(errors::DeadPeer(window))),
    }
}

impl Worker {
    pub(super) fn paused(&self) -> bool {
        self.pause.is_pause_requested()
    }

    pub(super) fn report(&self, status: SourceStatus) {
        if let Some(report) = &self.status {
            report(status);
        }
    }

    pub(super) fn dead_peer_window(&self) -> Duration {
        Duration::from_millis(self.config.connection.heartbeat_interval_ms.get())
            .saturating_mul(DEAD_PEER_HEARTBEATS)
            .max(self.config.timeout())
    }

    pub(super) fn validate_progress(&mut self) -> Result<()> {
        let Some(progress) = &mut self.progress else {
            return Ok(());
        };
        let snapshot = progress.snapshot()?;
        anyhow::ensure!(
            snapshot.failure.is_none()
                && snapshot.ready
                && snapshot.recovered
                && snapshot.admitting
                && snapshot.reset_generation == self.generation,
            "MySQL query progress was fenced or reset"
        );
        // The source's port view confirms the oldest position its active
        // subscribers saved; a lower view keeps the confirmation. A higher one
        // may lie beyond what this run admitted: when the view resumed the
        // source before folding in its subscribers' last saves, they return
        // with positions they saved before the restart.
        if let Some(position) = checkpoint(&snapshot, &self.source, self.binding)? {
            self.confirmed = self.confirmed.max(position.sequence()?);
        }
        Ok(())
    }

    pub(super) fn has_output(&self) -> bool {
        !self.output.is_empty()
    }

    /// Streams until a permanent failure. A transport failure reconnects at
    /// the end of the last emitted transaction with jittered exponential
    /// backoff until `reconnectBudgetMs` is spent.
    pub(super) async fn run(&mut self, sender: mpsc::Sender<OutputEnvelope>) -> Result<()> {
        loop {
            let error = match self.run_connected(&sender).await {
                Ok(()) => return Ok(()),
                Err(error) => error,
            };
            let deliberate = error.is::<PausedClose>();
            let budget = match self.reconnect_budget_ms.load(Ordering::Relaxed) {
                // A deliberate close while paused is not a failure: reopen
                // once even when reconnection after failures is disabled.
                0 if deliberate => self.config.timeout(),
                millis => Duration::from_millis(millis),
            };
            let reconnection = Reconnection {
                database: "MySQL",
                budget,
                reopen_timeout: self.config.timeout(),
                deliberate,
            };
            reconnect_loop(self, error, reconnection)
                .await
                .map_err(retry_later)?;
        }
    }

    pub(super) async fn close_quietly(&mut self) {
        if let Some(connection) = self.connection.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), connection.close()).await;
        }
    }

    /// Reopens replication at the end of the last emitted transaction (or
    /// where the current decoder started), after verifying that the server
    /// and the bound catalog facts are unchanged.
    pub(super) async fn reopen(&mut self) -> Result<()> {
        let point = match self.decoder.resume_point() {
            Some(resume) => StartPoint::Binlog {
                file: resume.file.clone(),
                offset: resume
                    .anchor
                    .as_ref()
                    .map_or(resume.end, |anchor| anchor.start),
                anchor: resume.anchor.clone(),
            },
            None => self.start.clone(),
        };
        let mut connection = Connection::connect(
            &self.config.connection,
            self.config.max_protocol_bytes.get(),
            self.config.timeout(),
        )
        .await?;
        let opened = async {
            let found = catalog::inspect_profile(&mut connection, &self.config, self.profile)
                .await?;
            if found.server != self.server {
                return Err(errors::unsupported(format!(
                    "MySQL server identity changed from {} to {} across a reconnect; resuming on \
                     another server (failover) is not supported",
                    self.server, found.server
                )));
            }
            let current = self.decoder.catalog().clone();
            if self.config.replay.is_some() {
                let binding = self.scope.binding(
                    &self.config,
                    &found.server,
                    &found.tables,
                    &self.source,
                    &self.stream,
                    self.positional,
                )?;
                if binding != self.binding {
                    return Err(errors::schema_changed(
                        "the selected tables or their keys changed while replication was disconnected",
                    ));
                }
            } else {
                for (table, columns) in &current {
                    match found.tables.get(table) {
                        Some(found_columns)
                            if catalog::key_facts(&self.config, table, columns, self.positional)?
                                != catalog::key_facts(
                                    &self.config,
                                    table,
                                    found_columns,
                                    self.positional,
                                )? =>
                        {
                            return Err(errors::schema_changed(format!(
                                "the key columns of selected table {table} changed while disconnected"
                            )));
                        }
                        Some(_) => {}
                        None if !self.config.tables.is_empty() => {
                            return Err(errors::schema_changed(format!(
                                "selected table {table} disappeared while disconnected"
                            )))
                        }
                        None => {}
                    }
                }
            }
            let logs = connection.query("SHOW BINARY LOGS").await?;
            match &point {
                StartPoint::Binlog { file, offset, .. } => {
                    ensure_retained(&self.source, &logs, file, *offset)?
                }
                StartPoint::History { file, boundary, .. } => {
                    ensure_retained(&self.source, &logs, file, *boundary)?
                }
                StartPoint::Gtid(_) => {}
            }
            let row_semantics = self.positional || self.config.output == MySqlOutput::Changes;
            open_decoder_with(
                &mut connection,
                &self.config,
                DecoderStart {
                    source: &self.source,
                    stream: &self.stream,
                    tables: current,
                    skipped: self.decoder.skipped().clone(),
                    binding: self.binding,
                    sequence: &self.sequence,
                    positional: self.positional,
                    point: &point,
                    finite: false,
                },
                row_semantics,
            )
            .await
        }
        .await;
        match opened {
            Ok(decoder) => {
                self.decoder = decoder;
                self.start = point;
                self.connection = Some(connection);
                Ok(())
            }
            Err(error) => {
                let _ = tokio::time::timeout(Duration::from_secs(1), connection.close()).await;
                Err(error)
            }
        }
    }

    /// Closes the connection gracefully for a Drain stop or after a failure.
    pub(super) async fn drain(&mut self) {
        if let Some(connection) = self.connection.take() {
            if let Err(error) = tokio::time::timeout(self.config.timeout(), connection.close())
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result)
            {
                log::debug!("MySQL replication close reported: {error:#}");
            }
        }
    }

    pub(super) async fn run_connected(
        &mut self,
        sender: &mpsc::Sender<OutputEnvelope>,
    ) -> Result<()> {
        loop {
            self.validate_progress()?;
            let paused = self.paused();
            // Pause at a transaction boundary: decoded output is held, and
            // the socket is drained into a bounded buffer so the server keeps
            // the connection.
            if paused && self.decoder.at_boundary() {
                if self.pause.sync() == PauseState::Paused {
                    self.paused_wait().await?;
                }
                continue;
            }
            let has_output = self.has_output();
            if !has_output && self.buffered.is_empty() && self.connection.is_none() {
                return Err(anyhow::Error::new(PausedClose));
            }
            let deadline = self.decoder.deadline();
            let window = self.dead_peer_window();
            let between = self.decoder.at_boundary();
            tokio::select! {
                biased;
                changed = progress_changed(&mut self.progress) => changed?,
                _ = async {
                    match deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => return Err(SourceTransactionError::Deadline.into()),
                _ = self.pause.pause_requested(), if !paused && between => {}
                permit = sender.reserve(), if has_output => {
                    let permit = permit.context("MySQL output receiver closed")?;
                    if let Some(envelope) = self.output.pop_front() {
                        permit.send(envelope);
                    }
                }
                frame = read_live(&mut self.connection, window), if !has_output && self.buffered.is_empty() => {
                    self.process(frame?).await?;
                }
                _ = std::future::ready(()), if !has_output && !self.buffered.is_empty() => {
                    if let Some(frame) = self.buffered.pop_front() {
                        self.buffered_bytes -= frame.len();
                        self.process(frame).await?;
                    }
                }
            }
        }
    }

    /// One wait while paused at a boundary: a pause or progress change, or
    /// one event read into the bounded buffer.
    pub(super) async fn paused_wait(&mut self) -> Result<()> {
        let window = self.dead_peer_window();
        let open = self.connection.is_some();
        tokio::select! {
            biased;
            _ = self.pause.changed() => {}
            changed = progress_changed(&mut self.progress) => changed?,
            frame = read_live(&mut self.connection, window), if open => match frame {
                Ok(frame) => self.hold(frame).await,
                Err(error) if errors::is_transient(&error) => {
                    log::info!("MySQL replication connection ended while paused; it reopens on resume: {error:#}");
                    self.close_quietly().await;
                }
                Err(error) => return Err(error),
            },
        }
        Ok(())
    }

    /// Buffers an event read while paused. Heartbeats are discarded; when
    /// the buffer would exceed `maxProtocolBytes`, the connection is closed
    /// deliberately and the buffer dropped, so Resume reopens at the last
    /// emitted transaction instead of holding unbounded memory.
    pub(super) async fn hold(&mut self, frame: Bytes) {
        if frame.get(4) == Some(&HEARTBEAT_EVENT) {
            return;
        }
        if self.buffered_bytes + frame.len() > self.config.max_protocol_bytes.get() {
            log::info!(
                "MySQL pause buffer is full; closing the replication connection until resume"
            );
            self.buffered.clear();
            self.buffered_bytes = 0;
            // Buffered frames were never decoded; reopening starts at the
            // decoder's last completed transaction.
            self.close_quietly().await;
            return;
        }
        self.buffered_bytes += frame.len();
        self.buffered.push_back(frame);
    }

    pub(super) async fn process(&mut self, frame: Bytes) -> Result<()> {
        if let Some(table) = self.decoder.new_table(&frame)? {
            self.refresh_table(table).await?;
        }
        if let Some(tables) = self.decoder.pending_inspection(&frame)? {
            self.inspect(&frame, tables).await?;
        }
        self.output.extend(self.decoder.decode(&frame)?);
        Ok(())
    }

    /// Reads the current catalog of `tables` through a separate connection.
    pub(super) async fn read_catalog(&self, tables: &[String]) -> Result<catalog::Inspection> {
        let mut config = self.config.clone();
        config.tables = tables.to_vec();
        config.table_keys.retain(|key| tables.contains(&key.table));
        let mut connection = Connection::connect(
            &config.connection,
            config.max_protocol_bytes.get(),
            config.timeout(),
        )
        .await?;
        let read = catalog::inspect_tables(&mut connection, &config, self.profile).await;
        let close = connection.close().await;
        let found = match (read, close) {
            (Ok(value), Ok(())) => value,
            (Err(error), Ok(())) | (Ok(_), Err(error)) => return Err(error),
            (Err(error), Err(cleanup)) => {
                return Err(OperationFailures::new(
                    "MySQL table inspection and cleanup failed",
                    vec![error, cleanup],
                )
                .into())
            }
        };
        if found.server != self.server {
            return Err(errors::unsupported(
                "MySQL table inspection reached another server",
            ));
        }
        Ok(found)
    }

    /// Re-reads selected tables named by a schema statement and applies the
    /// DDL policy.
    pub(super) async fn inspect(&mut self, frame: &[u8], tables: Vec<String>) -> Result<()> {
        let found = match self.read_catalog(&tables).await {
            Ok(found) => found,
            Err(error) if errors::is_transient(&error) => return Err(error),
            Err(error) if errors::is_permanent_source_failure(&error) => return Err(error),
            Err(error) => {
                return Err(errors::schema_changed(format!(
                    "selected tables {} can no longer be captured: {error:#}",
                    tables.join(", ")
                )))
            }
        };
        self.decoder
            .apply_inspection(frame, &tables, found.tables)?;
        log::info!(
            "MySQL schema statement on selected tables {} kept their keys; continuing",
            tables.join(", ")
        );
        self.capture_schema()
    }

    pub(super) fn capture_schema(&self) -> Result<()> {
        if self.positional {
            self.schema.capture_positional(self.decoder.catalog())
        } else {
            self.schema.capture(self.decoder.catalog())
        }
    }

    /// Adds a table that appeared in an untracked database-wide row source,
    /// or skips it when it cannot be captured.
    pub(super) async fn refresh_table(&mut self, table: String) -> Result<()> {
        let found = match self.read_catalog(std::slice::from_ref(&table)).await {
            Ok(found) => found,
            Err(error) if errors::is_transient(&error) => return Err(error),
            Err(error) => {
                log::warn!("MySQL skips new table {table}: {error:#}");
                self.decoder.skip_table(table);
                return Ok(());
            }
        };
        let mut tables = found.tables;
        match tables.remove(&table) {
            Some(columns) => self.decoder.include_table(table, columns)?,
            None => {
                log::warn!("MySQL skips new table {table}: it cannot be captured");
                self.decoder.skip_table(table);
                return Ok(());
            }
        }
        self.capture_schema()
    }
}

pub(super) async fn progress_changed(
    progress: &mut Option<Box<dyn SourceProgressUpdates>>,
) -> Result<()> {
    match progress {
        Some(progress) => progress.changed().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failure reconnection gave up on is transient when a later
    /// activation can resume, so reconciliation retries the source; a
    /// permanent failure keeps its own kind.
    #[test]
    fn a_failure_reconnection_gave_up_on_is_retried_later() {
        let ended = retry_later(
            anyhow::Error::new(errors::StreamEnded).context("MySQL reconnect budget exhausted"),
        );
        assert_eq!(
            drasi_contracts::failure_kind(&ended),
            Some(drasi_contracts::FailureKind::Transient)
        );
        let purged = retry_later(errors::unsupported("binlog_format is not ROW"));
        assert_ne!(
            drasi_contracts::failure_kind(&purged),
            Some(drasi_contracts::FailureKind::Transient)
        );
    }
}
