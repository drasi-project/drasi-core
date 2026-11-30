// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::journal::Handover;
use super::subscribers::{CatchUp, JournalRead, LiveJournal, Route};
use super::{journal, worker, SqliteConfig, SqliteConnectionOptions};
use anyhow::{Context, Result};
use bytes::Bytes;
use drasi_contracts::{
    workers::{join_owned_worker_gracefully, spawn_owned_blocking_worker, WorkerCompletion},
    BootstrapPreparation, BootstrapState, BootstrapWatermark, ChangeEnvelope, ComponentId,
    SourceCatchUp, SourceProgressKey, SourceProgressView, StreamId,
};
use std::{
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch, OwnedMutexGuard, RwLock},
    task::JoinHandle,
};
use uuid::Uuid;

#[derive(Default)]
struct Binding {
    prepared: bool,
    active: bool,
}

type Client = Arc<Mutex<Option<Weak<tokio::sync::OwnedSemaphorePermit>>>>;

/// One subscriber's session. Every session of a source shares its gate (held
/// by the live source or by a session reading the file directly), its source
/// owner and its live read lane.
struct Shared {
    worker: RwLock<Option<JoinHandle<Result<Option<Handover>>>>>,
    run: Mutex<Option<Arc<SnapshotRun>>>,
    lifecycle: tokio::sync::Mutex<()>,
    binding: Mutex<Binding>,
    handover: Mutex<Option<Handover>>,
    timeout: Duration,
    gate: Arc<tokio::sync::Mutex<()>>,
    client: Client,
    live: Arc<LiveJournal>,
    catch_up: tokio::sync::Mutex<Option<PreparedCatchUp>>,
}

/// A prepared catch-up: the subscriber's saved bootstrap state, unchanged
/// by the catch-up, and the reader once it has begun.
struct PreparedCatchUp {
    state: Option<Bytes>,
    reader: Option<CatchUp>,
    head: Option<(Uuid, u64)>,
}

struct SnapshotRun {
    shutdown: watch::Sender<bool>,
    lease: Mutex<Option<OwnedMutexGuard<()>>>,
}

impl Shared {
    fn ensure_run(&self, expected: &Arc<SnapshotRun>) -> Result<()> {
        anyhow::ensure!(
            self.run
                .lock()
                .map_err(|_| anyhow::anyhow!("SQLite snapshot run poisoned"))?
                .as_ref()
                .is_some_and(|run| Arc::ptr_eq(run, expected)),
            "SQLite snapshot stream belongs to a retired worker"
        );
        Ok(())
    }

    fn cancel(&self) -> Result<()> {
        if let Some(run) = self
            .run
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite snapshot run poisoned"))?
            .as_ref()
        {
            run.shutdown.send_replace(true);
        }
        Ok(())
    }

    fn current(&self) -> Result<Option<Handover>> {
        Ok(self
            .handover
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite handover poisoned"))?
            .clone())
    }

    /// End the current run: its file lease, if any, is released and the
    /// session may prepare again.
    fn release_run(&self) -> Result<()> {
        if let Some(run) = self
            .run
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite snapshot run poisoned"))?
            .take()
        {
            run.lease
                .lock()
                .map_err(|_| anyhow::anyhow!("SQLite snapshot lease poisoned"))?
                .take();
        }
        self.binding
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite snapshot binding poisoned"))?
            .active = false;
        Ok(())
    }

    async fn join(&self) -> Result<Option<Handover>> {
        let mut worker = self.worker.write().await;
        let result = join_owned_worker_gracefully(&mut worker, self.timeout).await;
        if worker.is_none() {
            self.release_run()?;
        }
        match result? {
            WorkerCompletion::Completed(result) => result,
            WorkerCompletion::Absent => Ok(None),
            WorkerCompletion::Cancelled => anyhow::bail!("SQLite snapshot worker was cancelled"),
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Err(error) = self.cancel() {
            log::error!("SQLite snapshot cancellation failed: {error:#}");
        }
        if self.worker.get_mut().is_some() {
            log::warn!("SQLite snapshot dropped without awaited cleanup");
        }
    }
}

/// Paired snapshots and catch-ups for the subscribers of a coordinated
/// SQLite source. The coordinator owns one of these; each subscriber's
/// provider uses its own [`Self::session`]. A subscriber owns its session's
/// worker and awaits cleanup even when its startup is cancelled.
pub struct SqliteSnapshot {
    source: ComponentId,
    stream: StreamId,
    config: SqliteConfig,
    options: SqliteConnectionOptions,
    progress: SourceProgressView,
    shared: Arc<Shared>,
}

impl SqliteSnapshot {
    pub fn new(
        source: ComponentId,
        stream: StreamId,
        config: SqliteConfig,
        progress: SourceProgressView,
    ) -> Result<Self> {
        Self::new_with_options(
            source,
            stream,
            config,
            SqliteConnectionOptions::default(),
            progress,
        )
    }

    /// As [`Self::new`], applying the source's connection options (such as
    /// `initSql`) to the snapshot connection.
    pub fn new_with_options(
        source: ComponentId,
        stream: StreamId,
        config: SqliteConfig,
        options: SqliteConnectionOptions,
        progress: SourceProgressView,
    ) -> Result<Self> {
        config.validate()?;
        options.validate(&config)?;
        anyhow::ensure!(
            config.path.is_some()
                && config.replay.is_some()
                && config.output == super::SqliteOutput::Transactions,
            "SQLite coordinated snapshot requires a file, journal bounds and complete transactions"
        );
        let timeout = config.timeout();
        Ok(Self {
            source,
            stream,
            config,
            options,
            progress,
            shared: Arc::new(Shared::new(
                timeout,
                Arc::new(tokio::sync::Mutex::new(())),
                Client::default(),
                Arc::new(LiveJournal::default()),
            )),
        })
    }

    /// A new subscriber's session, sharing this source's gate, owner and
    /// live read lane.
    pub fn session(&self) -> Self {
        Self {
            source: self.source.clone(),
            stream: self.stream.clone(),
            config: self.config.clone(),
            options: self.options.clone(),
            progress: self.progress.clone(),
            shared: Arc::new(Shared::new(
                self.shared.timeout,
                self.shared.gate.clone(),
                self.shared.client.clone(),
                self.shared.live.clone(),
            )),
        }
    }

    /// The lane the live source publishes for its subscribers' reads.
    pub fn live(&self) -> Arc<LiveJournal> {
        self.shared.live.clone()
    }

    pub fn bind_client(&self, owner: &Arc<tokio::sync::OwnedSemaphorePermit>) -> Result<()> {
        let binding = self
            .shared
            .binding
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite snapshot binding poisoned"))?;
        let mut client = self
            .shared
            .client
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite snapshot binding poisoned"))?;
        anyhow::ensure!(
            !binding.active && client.as_ref().and_then(Weak::upgrade).is_none(),
            "SQLite snapshot still belongs to another active client owner"
        );
        *client = Some(Arc::downgrade(owner));
        Ok(())
    }

    /// The live source's exclusive lease on the file. It waits for a
    /// subscriber that is reading the file directly; the live source then
    /// starts from its journal, created by the first snapshot.
    pub async fn live_boundary(&self) -> Result<OwnedMutexGuard<()>> {
        let lease = self.shared.gate.clone().lock_owned().await;
        anyhow::ensure!(
            self.shared
                .run
                .lock()
                .map_err(|_| anyhow::anyhow!("SQLite snapshot run poisoned"))?
                .is_none(),
            "SQLite snapshot is still active"
        );
        Ok(lease)
    }

    pub fn ensure_idle(&self) -> Result<()> {
        let _lease = self
            .shared
            .gate
            .clone()
            .try_lock_owned()
            .context("SQLite snapshot/live worker still requires cleanup")?;
        anyhow::ensure!(
            self.shared
                .run
                .lock()
                .map_err(|_| anyhow::anyhow!("SQLite snapshot run poisoned"))?
                .is_none(),
            "SQLite snapshot worker is not joined"
        );
        Ok(())
    }

    pub fn ensure_bindable(&self) -> Result<()> {
        anyhow::ensure!(
            !self
                .shared
                .binding
                .lock()
                .map_err(|_| anyhow::anyhow!("SQLite snapshot binding poisoned"))?
                .active,
            "SQLite snapshot still requires awaited cleanup before rebinding"
        );
        Ok(())
    }

    /// Where a read goes: directly to the file under the gate while no live
    /// worker owns it, otherwise to the live worker. Waits, within the
    /// snapshot timeout, while another subscriber reads the file directly or
    /// the live worker is starting.
    async fn route(&self) -> Result<Route> {
        let deadline = tokio::time::Instant::now() + self.config.timeout();
        loop {
            if let Ok(lease) = self.shared.gate.clone().try_lock_owned() {
                return Ok(Route::Direct {
                    path: self
                        .config
                        .path
                        .clone()
                        .context("SQLite coordinated snapshot requires a file")?,
                    busy: self.config.transactions.duration(),
                    lease,
                });
            }
            if let Some(lane) = self.shared.live.current() {
                return Ok(Route::Live(lane));
            }
            anyhow::ensure!(
                tokio::time::Instant::now() < deadline,
                "SQLite snapshot admission timed out; the active worker requires cleanup"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Shared {
    fn new(
        timeout: Duration,
        gate: Arc<tokio::sync::Mutex<()>>,
        client: Client,
        live: Arc<LiveJournal>,
    ) -> Self {
        Self {
            worker: RwLock::new(None),
            run: Mutex::new(None),
            lifecycle: tokio::sync::Mutex::new(()),
            binding: Mutex::new(Binding::default()),
            handover: Mutex::new(None),
            timeout,
            gate,
            client,
            live,
            catch_up: tokio::sync::Mutex::new(None),
        }
    }
}

/// A completed snapshot read on the live worker answers its journal
/// position; the handover is completed with it.
type LiveCompletion = (oneshot::Receiver<Result<(Uuid, u64)>>, Handover);

pub struct SnapshotReader {
    receiver: mpsc::Receiver<ChangeEnvelope>,
    shared: Arc<Shared>,
    run: Arc<SnapshotRun>,
    live: Option<LiveCompletion>,
}

impl SnapshotReader {
    pub async fn next(&mut self) -> Result<Option<ChangeEnvelope>> {
        self.shared.ensure_run(&self.run)?;
        if let Some(change) = self.receiver.recv().await {
            self.shared.ensure_run(&self.run)?;
            return Ok(Some(change));
        }
        let _lifecycle = self.shared.lifecycle.lock().await;
        self.shared.ensure_run(&self.run)?;
        let handover = match self.live.take() {
            Some((completion, mut handover)) => {
                let completed = completion
                    .await
                    .context("SQLite source stopped during the snapshot")
                    .and_then(|result| result);
                self.shared.release_run()?;
                let (epoch, position) = completed?;
                handover.epoch = epoch;
                handover.position = position;
                handover.completed = true;
                handover
            }
            None => self
                .shared
                .join()
                .await?
                .context("SQLite snapshot did not complete")?,
        };
        *self
            .shared
            .handover
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite handover poisoned"))? = Some(handover);
        Ok(None)
    }
}

impl Drop for SnapshotReader {
    fn drop(&mut self) {
        self.run.shutdown.send_replace(true);
    }
}

/// A returning subscriber's catch-up records, then its end.
pub struct CatchUpReader {
    shared: Arc<Shared>,
}

impl CatchUpReader {
    pub async fn next(&mut self) -> Result<Option<ChangeEnvelope>> {
        let mut prepared = self.shared.catch_up.lock().await;
        let prepared = prepared
            .as_mut()
            .context("SQLite catch-up was not prepared")?;
        let Some(reader) = prepared.reader.as_mut() else {
            return Ok(None);
        };
        if let Some(change) = reader.next().await? {
            return Ok(Some(change));
        }
        // Done: release the hold or the file before the session completes.
        prepared.head = Some((reader.epoch(), reader.head()));
        prepared.reader = None;
        Ok(None)
    }
}

impl SqliteSnapshot {
    pub async fn prepare_with_state(
        &self,
        state: &dyn BootstrapState,
    ) -> Result<BootstrapPreparation> {
        self.prepare_for(state, &self.progress).await
    }

    /// Prepare one subscriber's snapshot, checked against that subscriber's
    /// own saved progress.
    pub async fn prepare_for(
        &self,
        state: &dyn BootstrapState,
        subscriber: &SourceProgressView,
    ) -> Result<BootstrapPreparation> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        anyhow::ensure!(
            self.shared.worker.read().await.is_none(),
            "SQLite snapshot requires awaited cleanup before preparation"
        );
        let progress = subscriber.snapshot()?;
        anyhow::ensure!(
            progress.recovered && progress.failure.is_none(),
            "SQLite snapshot requires recovered owner progress"
        );
        let handover = state
            .read()
            .await?
            .map(|bytes| serde_json::from_slice::<Handover>(&bytes))
            .transpose()?;
        let source = SourceProgressKey::Source(self.source.clone());
        // A subscriber its recovery policy reset subscribes again with a new
        // snapshot at the journal head; its earlier one no longer applies.
        let reset = progress.reset_generation > 0
            && !progress.bootstrap_complete
            && !progress.checkpoints.contains_key(&source);
        let handover = handover.filter(|handover| !(reset && handover.completed));
        if let Some(handover) = &handover {
            anyhow::ensure!(
                handover.version == 1 && handover.binding == self.binding()?,
                "SQLite snapshot binding changed"
            );
            let checkpoint = journal::checkpoint(&progress, &self.source, handover.epoch)?;
            anyhow::ensure!(
                handover.completed == checkpoint.is_some()
                    && handover.completed == progress.bootstrap_complete,
                "SQLite handover and owner progress disagree; explicit recovery required"
            );
        } else {
            anyhow::ensure!(
                !progress.bootstrap_complete && !progress.checkpoints.contains_key(&source),
                "SQLite handover ownership state is missing"
            );
        }
        let mut binding = self
            .shared
            .binding
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite snapshot binding poisoned"))?;
        anyhow::ensure!(
            !binding.active,
            "SQLite snapshot requires cleanup before preparation"
        );
        *self
            .shared
            .handover
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite handover poisoned"))? = handover;
        binding.prepared = true;
        Ok(BootstrapPreparation::Ready)
    }

    fn binding(&self) -> Result<String> {
        journal::binding(
            &self.config,
            &self.source,
            &self.stream,
            &self.progress,
            true,
        )
    }

    /// The snapshot of every captured table.
    pub async fn snapshot_with_state(&self, state: &dyn BootstrapState) -> Result<SnapshotReader> {
        self.snapshot_with_labels(state, None).await
    }

    /// The snapshot of the captured tables whose label (the table name) the
    /// query declares; `None` reads every captured table. While the source
    /// runs, its worker reads them at its journal head; otherwise a snapshot
    /// worker reads the file at its journal head, creating the journal on
    /// the first snapshot.
    pub async fn snapshot_with_labels(
        &self,
        state: &dyn BootstrapState,
        labels: Option<drasi_contracts::BootstrapLabels>,
    ) -> Result<SnapshotReader> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        let route = self.route().await?;
        let client = {
            let mut binding = self
                .shared
                .binding
                .lock()
                .map_err(|_| anyhow::anyhow!("SQLite snapshot binding poisoned"))?;
            anyhow::ensure!(
                binding.prepared && !binding.active,
                "SQLite snapshot requires preparation and completed cleanup"
            );
            let client = self
                .shared
                .client
                .lock()
                .map_err(|_| anyhow::anyhow!("SQLite snapshot binding poisoned"))?
                .as_ref()
                .map(|owner| {
                    owner
                        .upgrade()
                        .context("SQLite snapshot source owner was dropped")
                })
                .transpose()?;
            binding.active = true;
            client
        };
        let opened = self.open_snapshot(state, labels, route, client).await;
        if opened.is_err() {
            self.shared.release_run()?;
        }
        opened
    }

    async fn open_snapshot(
        &self,
        state: &dyn BootstrapState,
        labels: Option<drasi_contracts::BootstrapLabels>,
        route: Route,
        client: Option<Arc<tokio::sync::OwnedSemaphorePermit>>,
    ) -> Result<SnapshotReader> {
        let handover = match self.shared.current()? {
            Some(handover) => {
                anyhow::ensure!(!handover.completed, "completed SQLite initialization requires explicit retirement, not automatic replacement");
                handover
            }
            None => Handover {
                version: 1,
                epoch: Uuid::new_v4(),
                binding: self.binding()?,
                completed: false,
                position: 0,
            },
        };
        state
            .write(Bytes::from(serde_json::to_vec(&handover)?))
            .await?;
        *self
            .shared
            .handover
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite handover poisoned"))? = Some(handover.clone());
        let lease = match route {
            Route::Direct { lease, .. } => Some(lease),
            Route::Live(_) => None,
        };
        let live = lease.is_none();
        let run = Arc::new(SnapshotRun {
            shutdown: watch::channel(false).0,
            lease: Mutex::new(lease),
        });
        *self
            .shared
            .run
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite snapshot run poisoned"))? = Some(run.clone());
        let (outputs, receiver) = mpsc::channel(self.config.output_capacity.get());
        if live {
            let lane = self
                .shared
                .live
                .current()
                .context("SQLite source stopped")?;
            let (response, completion) = oneshot::channel();
            lane.send(JournalRead::Snapshot {
                labels,
                outputs,
                shutdown: run.shutdown.subscribe(),
                response,
            })
            .map_err(|_| anyhow::anyhow!("SQLite source stopped"))?;
            return Ok(SnapshotReader {
                receiver,
                shared: self.shared.clone(),
                run,
                live: Some((completion, handover)),
            });
        }
        let work = worker::SnapshotWork {
            source: self.source.clone(),
            stream: self.stream.clone(),
            config: self.config.clone(),
            options: self.options.clone(),
            owner: self.progress.clone(),
            progress: self.progress.snapshot()?,
            handover,
            outputs,
            shutdown: run.shutdown.subscribe(),
            labels,
        };
        let owned_run = run.clone();
        spawn_owned_blocking_worker(&self.shared.worker, move || {
            let _owner = (client, owned_run);
            let result = worker::snapshot(work);
            if let Err(error) = &result {
                log::error!("SQLite snapshot failed: {error:#}");
            }
            result
        })
        .await?;
        Ok(SnapshotReader {
            receiver,
            shared: self.shared.clone(),
            run,
            live: None,
        })
    }

    /// The handover: the journal position the snapshot covers, from which
    /// the subscriber's live changes start.
    pub async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        if let Some(prepared) = self.shared.catch_up.lock().await.as_ref() {
            let (epoch, head) = prepared.head.context("SQLite catch-up did not complete")?;
            return self.watermark(epoch, head);
        }
        let handover = self
            .shared
            .current()?
            .context("SQLite snapshot handover is missing")?;
        anyhow::ensure!(handover.completed, "SQLite snapshot is incomplete");
        self.watermark(handover.epoch, handover.position)
    }

    fn watermark(&self, epoch: Uuid, position: u64) -> Result<Vec<BootstrapWatermark>> {
        Ok(vec![BootstrapWatermark {
            producer: None,
            stream: self.stream.clone(),
            source_id: Some(self.source.clone()),
            sequence: position,
            position: Some(journal::identity(epoch, position)?),
        }])
    }

    pub fn completion_state(&self) -> Result<Option<Bytes>> {
        if let Ok(prepared) = self.shared.catch_up.try_lock() {
            if let Some(prepared) = prepared.as_ref() {
                return Ok(prepared.state.clone());
            }
        }
        let handover = self
            .shared
            .current()?
            .context("SQLite snapshot handover is missing")?;
        anyhow::ensure!(handover.completed, "SQLite snapshot is incomplete");
        Ok(Some(Bytes::from(serde_json::to_vec(&handover)?)))
    }

    /// Prepare a returning subscriber's catch-up after `after`, its saved
    /// checkpoint for this source: `ResetRequired` when the journal no
    /// longer retains every change after it. The retained changes are then
    /// held for this subscriber until its catch-up ends; a stopped
    /// subscriber holds nothing.
    pub async fn prepare_catch_up(
        &self,
        state: &dyn BootstrapState,
        subscriber: &SourceProgressView,
        after: &SourceCatchUp,
    ) -> Result<BootstrapPreparation> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        let progress = subscriber.snapshot()?;
        anyhow::ensure!(
            progress.recovered && progress.failure.is_none(),
            "SQLite catch-up requires recovered subscriber progress"
        );
        anyhow::ensure!(
            after.source == self.source,
            "SQLite catch-up names another source"
        );
        let saved = state.read().await?;
        if let Some(bytes) = &saved {
            let handover: Handover = serde_json::from_slice(bytes)?;
            anyhow::ensure!(
                handover.version == 1 && handover.binding == self.binding()?,
                "SQLite snapshot binding changed"
            );
        }
        let (epoch, sequence) = journal::position_of(
            after
                .position
                .as_deref()
                .context("SQLite catch-up has no journal position")?,
        )?;
        anyhow::ensure!(
            sequence == after.sequence,
            "SQLite catch-up position does not match its sequence"
        );
        let mut prepared = self.shared.catch_up.lock().await;
        // A previous catch-up of this session releases its hold first.
        prepared.take();
        let route = self.route().await?;
        let reader = CatchUp::open(
            route,
            self.source.clone(),
            self.stream.clone(),
            self.config.transactions,
            epoch,
            sequence,
        )
        .await?;
        let preparation = if reader.is_some() {
            BootstrapPreparation::Ready
        } else {
            BootstrapPreparation::ResetRequired
        };
        *prepared = Some(PreparedCatchUp {
            state: saved,
            reader,
            head: None,
        });
        Ok(preparation)
    }

    /// The records of a prepared catch-up.
    pub fn catch_up(&self) -> CatchUpReader {
        CatchUpReader {
            shared: self.shared.clone(),
        }
    }

    pub async fn stop(&self) -> Result<()> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        self.shared.catch_up.lock().await.take();
        self.shared.cancel()?;
        self.shared
            .binding
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite snapshot binding poisoned"))?
            .prepared = false;
        self.shared.join().await?;
        Ok(())
    }
}
