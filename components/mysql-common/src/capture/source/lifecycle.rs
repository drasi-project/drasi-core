// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source's lifecycle: start, pause, resume, stop and its readers.

use super::*;

impl MySqlSource {
    pub fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    pub fn replay_retention(&self) -> Option<StorageDurability> {
        (self.config.replay == Some(MySqlRetention::UntilProcessed))
            .then_some(StorageDurability::LOCAL_PROCESS_RESTART)
    }
    /// The engine configuration, nested under `settings` (the in-process
    /// wrapper's configuration shape).
    pub fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::json!({"stream": self.stream.as_str(), "settings": self.config}))
    }
    /// The engine configuration this object runs with.
    pub fn config(&self) -> &MySqlConfig {
        &self.config
    }
    /// Reports readiness changes to `report`.
    pub fn with_status(mut self, report: StatusSink) -> Self {
        self.status = Some(report);
        self
    }
    /// Whether a worker is owned (running, or awaiting cleanup).
    pub fn is_running(&mut self) -> bool {
        self.worker.is_some()
    }
    /// Whether the worker has acknowledged a pause.
    pub fn is_paused(&self) -> bool {
        self.pause.is_paused()
    }
    /// Applies a new `reconnectBudgetMs` to the running worker's next
    /// transport failure.
    pub fn set_reconnect_budget(&mut self, millis: u64) {
        self.reconnect_budget_ms.store(millis, Ordering::Relaxed);
        self.config.reconnect_budget_ms = millis;
    }
    /// Replaces the connection and operational settings of a stopped source.
    /// The selection and the output contract must stay unchanged; the caller
    /// checks start-position changes against the committed cursor.
    pub fn reconfigure(&mut self, config: MySqlConfig) -> Result<()> {
        anyhow::ensure!(
            self.worker.is_none(),
            "MySQL reconfiguration requires a stopped source"
        );
        let current = &self.config;
        let snapshot =
            |start: &MySqlStartPosition| matches!(start, MySqlStartPosition::Snapshot { .. });
        anyhow::ensure!(
            current.connection.database == config.connection.database
                && current.tables == config.tables
                && current.table_keys == config.table_keys
                && snapshot(&current.start) == snapshot(&config.start)
                && current.output == config.output
                && current.replay == config.replay,
            "MySQL reconfiguration cannot change fields bound to the committed cursor"
        );
        config.validate()?;
        self.reconnect_budget_ms
            .store(config.reconnect_budget_ms, Ordering::Relaxed);
        self.config = config;
        Ok(())
    }

    pub(super) fn report(&self, status: SourceStatus) {
        if let Some(report) = &self.status {
            report(status);
        }
    }

    /// Starts with no host deadline, cancellation or credentials.
    pub async fn start(&mut self) -> Result<()> {
        self.start_with(Activation::default()).await
    }

    /// Waits for progress readiness (bounded only by the host deadline and
    /// cancellation), opens replication within `ioTimeoutMs`, and spawns the
    /// worker. A failed or cancelled start keeps the cleanup guard: Stop is
    /// required before the next start.
    pub async fn start_with(&mut self, activation: Activation<'_>) -> Result<()> {
        anyhow::ensure!(!self.disposed, "MySQL source was disposed");
        anyhow::ensure!(
            !self.cleanup_required,
            "MySQL source requires awaited cleanup before restart"
        );
        self.credentials = activation.credentials;
        self.cleanup_required = true;
        self.schema.clear()?;
        let io = self.config.timeout();
        let opened = run_within(activation.cancellation, activation.deadline, async {
            // A source initialized from a published snapshot starts at a
            // subscriber's handover, so it waits for the first completed
            // snapshot; its progress then records one.
            let published = self.published_snapshot;
            let snapshot = match &self.progress {
                Some(progress) => {
                    // Nobody may ever complete a snapshot when every
                    // subscriber is stopped or failed: the start never
                    // waits for that.
                    let snapshot = progress
                        .wait_for(|snapshot| {
                            snapshot.ready
                                && (!published
                                    || snapshot.bootstrap_complete
                                    || snapshot.history_unheld)
                        })
                        .await?;
                    anyhow::ensure!(
                        snapshot.ready
                            && snapshot.recovered
                            && snapshot.admitting
                            && snapshot.failure.is_none(),
                        "MySQL replay requires ready, admitting and unfenced query progress"
                    );
                    Some(snapshot)
                }
                None => None,
            };
            if published && snapshot.as_ref().is_some_and(|s| !s.bootstrap_complete) {
                return Ok(None);
            }
            match tokio::time::timeout(io, self.prepare(snapshot))
                .await
                .context("MySQL connection setup exceeded ioTimeoutMs")?
            {
                Ok(worker) => Ok(Some(worker)),
                Err(error) if self.parks_on(&error) => {
                    log::warn!(
                        "MySQL source {} cannot resume from its port view: {error:#}",
                        self.descriptor.id()
                    );
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
        .await;
        let opened = opened.map_err(|error| {
            if error.is::<Interrupted>() {
                error.context("MySQL start")
            } else {
                error
            }
        });
        match opened? {
            Some(worker) => self.launch(worker).await?,
            None => {
                // Its subscribers fail or reset on their own; the source
                // streams once one of them has a retained boundary.
                log::warn!(
                    "MySQL source {} has no retained subscriber boundary; it starts and waits \
                     for a subscriber's new snapshot",
                    self.descriptor.id()
                );
                self.pause.resume();
                self.parked = true;
            }
        }
        self.report(SourceStatus::Ready);
        Ok(())
    }

    /// Whether a start that cannot resume parks instead of failing: a source
    /// started from coordinated snapshots whose view names history the
    /// server no longer retains. Each subscriber resets or fails on its own.
    pub(super) fn parks_on(&self, error: &anyhow::Error) -> bool {
        self.published_snapshot
            && matches!(
                drasi_contracts::source_failure(error),
                Some(SourceFailure::PositionUnavailable(_))
            )
    }

    /// Opens replication for a parked source once a subscriber's snapshot
    /// gives its port view a retained boundary.
    pub(super) async fn unpark(&mut self) -> Result<()> {
        let mut updates = self
            .progress
            .as_ref()
            .context("a parked MySQL source has no port view")?
            .subscribe()?;
        loop {
            let snapshot = updates.snapshot()?;
            anyhow::ensure!(
                snapshot.failure.is_none(),
                "MySQL replay requires unfenced query progress"
            );
            if snapshot.ready
                && snapshot.recovered
                && snapshot.admitting
                && snapshot.bootstrap_complete
            {
                match tokio::time::timeout(self.config.timeout(), self.prepare(Some(snapshot)))
                    .await
                    .context("MySQL connection setup exceeded ioTimeoutMs")?
                {
                    Ok(worker) => {
                        self.parked = false;
                        log::info!(
                            "MySQL source {} resumes from a subscriber's new boundary",
                            self.descriptor.id()
                        );
                        return self.launch(worker).await;
                    }
                    Err(error) if self.parks_on(&error) => {
                        log::debug!("MySQL source is still parked: {error:#}");
                    }
                    Err(error) => return Err(error),
                }
            }
            updates.changed().await?;
        }
    }

    /// Spawns the replication worker of a started activation.
    pub(super) async fn launch(&mut self, mut worker: Worker) -> Result<()> {
        let (sender, receiver) = mpsc::channel(1);
        self.receiver = Some(receiver);
        let mut shutdown = self.shutdown.arm();
        self.pause.resume();
        let status = self.status.clone();
        own_component_worker(&mut self.worker, async move {
            let stopped = tokio::select! {
                biased;
                mode = shutdown.requested() => Ok(mode == Shutdown::Drain),
                result = worker.run(sender) => Err(result),
            };
            let result = match stopped {
                Ok(drain) => {
                    if drain {
                        worker.drain().await;
                    }
                    Ok(())
                }
                Err(result) => {
                    worker.drain().await;
                    result
                }
            };
            // The worker's pause gate drops with it, so a pending pause
            // settles: nothing is read or emitted after exit.
            drop(worker);
            if let Err(error) = &result {
                log::error!("MySQL replication stopped: {error:#}");
                if let Some(status) = status {
                    status(SourceStatus::Failed(format!("{error:#}")));
                }
            }
            result
        })?;
        Ok(())
    }

    /// Stops reading and emitting at the next transaction boundary. The
    /// connection stays open while the paused socket fits a bounded buffer.
    /// A cancelled or expired pause leaves the source running.
    pub async fn pause(
        &mut self,
        deadline: Option<Instant>,
        cancellation: Option<&CancellationToken>,
    ) -> Result<()> {
        if self.worker.is_none() {
            return Ok(());
        }
        let deadline = deadline.unwrap_or_else(|| Instant::now() + self.config.timeout());
        let cancellation = cancellation.cloned().unwrap_or_default();
        self.pause
            .pause(Some(deadline), &cancellation)
            .await
            .map_err(anyhow::Error::new)
            .context("MySQL could not reach a transaction boundary before the pause deadline")
    }

    /// Reopens exactly what Pause closed.
    pub fn resume(&mut self) {
        self.pause.resume();
    }

    /// Stops with `Drain` and the configured I/O timeout.
    pub async fn stop(&mut self) -> Result<()> {
        self.stop_with(StopMode::Drain, None).await
    }

    /// `Drain` closes the replication connection gracefully; `Abort` cancels
    /// the worker. On expiry the worker stays owned and the error is
    /// retryable: a later Stop completes the cleanup. An earlier replication
    /// failure was reported through `next` and does not fail Stop.
    pub async fn stop_with(&mut self, mode: StopMode, deadline: Option<Instant>) -> Result<()> {
        let shutdown = self.shutdown.stop(mode);
        let timeout = deadline.map_or(self.config.timeout(), |deadline| {
            deadline.saturating_duration_since(Instant::now())
        });
        let joined = if shutdown == Shutdown::Abort {
            cancel_owned_worker(&mut self.worker, timeout).await
        } else {
            join_owned_worker(&mut self.worker, timeout).await
        };
        match joined {
            Ok(WorkerCompletion::Completed(Err(error))) => {
                log::debug!("MySQL worker had already failed: {error:#}");
            }
            Ok(_) => {}
            Err(error @ WorkerCleanupError::TimedOut { .. }) => {
                return Err(anyhow::Error::new(error)
                    .context("MySQL replication did not stop within its deadline"))
            }
            Err(error) => return Err(error.into()),
        }
        self.receiver = None;
        self.parked = false;
        self.schema.clear()?;
        self.cleanup_required = false;
        Ok(())
    }

    /// Retires the schema publication. The source owns no server-side state,
    /// so erasing disposal has nothing to remove; it is idempotent. The SDK
    /// disposes only a stopped source.
    pub fn dispose(&mut self) {
        self.schema.retire();
        self.receiver = None;
        self.disposed = true;
    }
}

impl MySqlSource {
    pub fn schema_reader(&self) -> Arc<dyn drasi_contracts::SourceSchemaReader> {
        self.schema.reader()
    }
    pub fn recovery_reader(&self) -> Option<SourceProgressView> {
        self.progress.clone()
    }
    pub async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        if self.parked {
            self.unpark().await?;
        }
        let receiver = self
            .receiver
            .as_mut()
            .context("MySQL source is not running")?;
        if let Some(envelope) = receiver.recv().await {
            return Ok(Some(envelope));
        }
        match join_owned_worker(&mut self.worker, self.config.timeout()).await? {
            WorkerCompletion::Completed(Err(error)) => Err(error),
            _ => anyhow::bail!("MySQL replication ended; stop and restart the source"),
        }
    }
}
