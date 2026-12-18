// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Pairs the GitHub source with its subscribers' coordinated bootstrap
//! providers (`drasi.bootstrap-provider/github-coordinated`).
//!
//! - A new subscriber's snapshot is what the source holds of GitHub, read at
//!   the journal head in one consistent view, and the head is its handover:
//!   the subscriber's live stream starts after it, so no delivery during the
//!   snapshot is lost or applied out of order. While the source runs, it
//!   first reads every served repository again (within
//!   `snapshotReadTimeoutMs`), so the snapshot is GitHub's current state;
//!   what that read changes is journaled for every subscriber. While the
//!   source is not running the snapshot is the journal's state, and the
//!   source reads the repositories when it starts.
//! - A returning subscriber catches up from the journal after its saved
//!   position, separately from the live stream, and the records it reads are
//!   held until it is done. When they are no longer retained, only that
//!   subscriber resets or fails, as its recovery policy says.

use crate::{
    component::{GitHubSource, Live, SourceBinding},
    config::GitHubSourceConfig,
    store::{self, Hold, Store},
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use bytes::Bytes;
use drasi_plugin_sdk::contracts::runtime::workers::{SnapshotRun, SnapshotWorker};
use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_plugin_sdk::contracts::{
    BootstrapLabels, BootstrapPreparation, BootstrapProtocol, BootstrapSnapshot, BootstrapState,
    BootstrapWatermark, ChangeEnvelope, ComponentId, GraphChangeCodec, SourceCatchUp,
    SourceProgressKey, SourceProgressView, StreamId,
};
use drasi_plugin_sdk::lifecycle::{CancellationToken, LifecycleError};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    wire::CreateRequest, Component, ControlSender, CreatedComponent, DurableBootstrapProvider,
    PluginSourceBootstrapCoordinator, ServiceBindings, SourceBootstrapLiveProgress,
    SourceBootstrapProgress,
};
use serde::{Deserialize, Serialize};
use std::{
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

const HANDOVER_VERSION: u32 = 1;
/// Journal records read at once for a catch-up.
const CATCH_UP_PAGE: usize = 64;
/// Elements or records read ahead of a subscriber that applies them.
const READ_AHEAD: usize = 256;
/// The longest a snapshot or catch-up may take, the subscriber's own pace
/// included: a subscriber that stalls does not pin the journal's read
/// transaction.
const READ_DEADLINE: Duration = Duration::from_secs(30 * 60);
/// How long Stop waits for a reader that was asked to stop.
const READER_STOP_WAIT: Duration = Duration::from_secs(30);

type Changes = Pin<Box<dyn futures::Stream<Item = Result<ChangeEnvelope>> + Send>>;

/// Set once the coordinator stops; every member then refuses work.
#[derive(Clone, Default)]
pub(crate) struct Retired(CancellationToken);

impl Retired {
    pub(crate) fn ensure_active(&self) -> Result<()> {
        anyhow::ensure!(
            !self.0.is_cancelled(),
            "the GitHub source/bootstrap binding is retired"
        );
        Ok(())
    }

    fn retire(&self) {
        self.0.cancel();
    }
}

/// A subscriber's bootstrap state: the journal and position its snapshot
/// handed over at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Handover {
    version: u32,
    epoch: Uuid,
    binding: String,
    completed: bool,
    position: u64,
}

pub(crate) struct Coordinator {
    request: CreateRequest,
    config: GitHubSourceConfig,
    owner: SourceProgressView,
    live: Arc<Live>,
    source_owner: Arc<Semaphore>,
    current_source: Arc<Mutex<Weak<OwnedSemaphorePermit>>>,
    retired: Retired,
    /// Every subscriber's session, stopped with the coordinator.
    sessions: Mutex<Vec<Weak<Provider>>>,
    stopping: tokio::sync::Mutex<Vec<Arc<Provider>>>,
    /// How long a snapshot or catch-up may take to be read.
    read_deadline: Duration,
    reader_stop_wait: Duration,
}

impl Coordinator {
    /// `config` is the request's configuration, already parsed and validated
    /// by the factory.
    pub(crate) fn new(
        request: &CreateRequest,
        config: GitHubSourceConfig,
        progress: SourceBootstrapProgress,
    ) -> Result<Self> {
        let scope = request
            .scope
            .as_ref()
            .context("GitHub coordination requires graph scope")?;
        let SourceBootstrapProgress::Single(owner) = progress;
        anyhow::ensure!(
            owner.graph_id() == scope.graph_id,
            "the GitHub coordinator's progress belongs to another graph"
        );
        Ok(Self {
            request: request.clone(),
            config,
            owner,
            live: Arc::new(Live::new(scope.clone())),
            source_owner: Arc::new(Semaphore::new(1)),
            current_source: Arc::new(Mutex::new(Weak::new())),
            retired: Retired::default(),
            sessions: Mutex::new(Vec::new()),
            stopping: tokio::sync::Mutex::new(Vec::new()),
            read_deadline: READ_DEADLINE,
            reader_stop_wait: READER_STOP_WAIT,
        })
    }

    /// Gives its reads `deadline` instead of [`READ_DEADLINE`].
    #[cfg(test)]
    pub(crate) fn with_read_deadline(mut self, deadline: Duration) -> Self {
        self.read_deadline = deadline;
        self
    }

    fn ensure_active(&self) -> Result<()> {
        self.retired.ensure_active()
    }

    /// One subscriber's provider: a snapshot, or with `after` a catch-up.
    fn provider(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&BootstrapLabels>,
        after: Option<SourceCatchUp>,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        self.ensure_active()?;
        anyhow::ensure!(
            self.owner.serves(&self.request.id, query, &progress),
            "GitHub bootstrap requires the actual progress of a subscriber of the source"
        );
        let provider = Arc::new(Provider {
            reader: Arc::new(SnapshotWorker::new(
                "GitHub snapshot",
                self.reader_stop_wait,
            )),
            runs: Arc::default(),
            config: self.config.clone(),
            source: self.request.id.clone(),
            stream: self.config.stream.clone(),
            binding: binding(&self.request, &self.config.stream),
            live: self.live.clone(),
            labels: labels.cloned(),
            progress,
            after,
            retired: self.retired.clone(),
            read_deadline: self.read_deadline,
            source_owner: self.current_source.clone(),
            session: tokio::sync::Mutex::new(Session::default()),
        });
        {
            let mut sessions = self.sessions.lock_recover();
            sessions.retain(|session| session.strong_count() > 0);
            sessions.push(Arc::downgrade(&provider));
        }
        self.ensure_active()?;
        Ok(provider)
    }

    /// The coordinated source, bound to this coordinator.
    pub(crate) fn source(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        live: SourceBootstrapLiveProgress,
        services: ServiceBindings,
    ) -> Result<GitHubSource> {
        self.ensure_active()?;
        drasi_plugin_sdk::ensure_coordinated_request(&self.request, request, "GitHub")?;
        let scope = request
            .scope
            .as_ref()
            .context("the GitHub source's scope is missing")?;
        let SourceBootstrapLiveProgress::Single(reader) = live;
        anyhow::ensure!(
            reader.graph_id() == scope.graph_id
                && reader.component_id() == self.owner.component_id(),
            "the GitHub source's live progress does not match its coordinator's"
        );
        let owner = Arc::new(
            self.source_owner
                .clone()
                .try_acquire_owned()
                .context("the GitHub coordinator still belongs to another source")?,
        );
        *self.current_source.lock_recover() = Arc::downgrade(&owner);
        let source = GitHubSource::new(
            crate::describe(request.id.clone())?,
            self.config.clone(),
            reader,
            services.credentials,
            control,
            self.live.clone(),
            Some(SourceBinding {
                _owner: owner,
                retired: self.retired.clone(),
            }),
        )?;
        self.ensure_active()?;
        Ok(source)
    }
}

/// What binds a subscriber's handover to this source: the graph, the source
/// and its stream.
fn binding(request: &CreateRequest, stream: &StreamId) -> String {
    let graph = request
        .scope
        .as_ref()
        .map(|scope| scope.graph_id.as_str())
        .unwrap_or_default();
    format!("github:{graph}:{}:{stream}", request.id)
}

#[async_trait]
impl PluginSourceBootstrapCoordinator for Coordinator {
    fn protocol(&self) -> BootstrapProtocol {
        drasi_github_common::coordination_protocol()
    }

    fn create_source(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        live: SourceBootstrapLiveProgress,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        let source = self.source(request, control, live, services)?;
        Ok(Component::Source(Box::new(source)).into())
    }

    fn open(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&BootstrapLabels>,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        self.provider(query, progress, labels, None)
    }

    fn catches_up(&self) -> bool {
        true
    }

    fn open_catch_up(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&BootstrapLabels>,
        after: &SourceCatchUp,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        self.provider(query, progress, labels, Some(after.clone()))
    }

    async fn stop(&self) -> Result<()> {
        self.retired.retire();
        let mut stopping = self.stopping.lock().await;
        stopping.extend(
            self.sessions
                .lock_recover()
                .drain(..)
                .filter_map(|session| session.upgrade()),
        );
        for session in stopping.iter() {
            session.reader.cancel();
        }
        while let Some(session) = stopping.last() {
            session
                .stop_reader()
                .await
                .map_err(LifecycleError::retryable)?;
            session.release().await;
            stopping.pop();
        }
        Ok(())
    }
}

/// One subscriber's session.
#[derive(Default)]
struct Session {
    prepared: bool,
    /// The snapshot's handover: saved, then completed with the head the
    /// snapshot was read at.
    handover: Option<Handover>,
    /// Set when the snapshot's stream has ended.
    finished: Arc<AtomicBool>,
    catch_up: Option<CatchUp>,
}

/// A prepared catch-up.
struct CatchUp {
    /// The subscriber's saved bootstrap state, unchanged by the catch-up.
    state: Option<Bytes>,
    epoch: Uuid,
    after: u64,
    head: u64,
    /// Keeps the records after `after` until the catch-up has read them.
    hold: Option<Arc<Mutex<Option<Hold>>>>,
}

struct Provider {
    /// The owned reader of the snapshot or catch-up being streamed.
    reader: Arc<SnapshotWorker<bool>>,
    /// Serializes a read's start, its stream's final join and Stop.
    runs: Arc<tokio::sync::Mutex<()>>,
    config: GitHubSourceConfig,
    source: ComponentId,
    stream: StreamId,
    binding: String,
    live: Arc<Live>,
    /// The labels the query reads: only their elements are snapshotted.
    labels: Option<BootstrapLabels>,
    progress: SourceProgressView,
    /// A returning subscriber's saved position: this provider answers its
    /// catch-up instead of a snapshot.
    after: Option<SourceCatchUp>,
    retired: Retired,
    /// How long this provider's read may take.
    read_deadline: Duration,
    source_owner: Arc<Mutex<Weak<OwnedSemaphorePermit>>>,
    session: tokio::sync::Mutex<Session>,
}

impl Provider {
    fn ensure_active(&self) -> Result<()> {
        self.retired.ensure_active()
    }

    fn ensure_source_owner(&self) -> Result<()> {
        self.ensure_active()?;
        anyhow::ensure!(
            self.source_owner.lock_recover().upgrade().is_some(),
            "the GitHub paired bootstrap has no source"
        );
        Ok(())
    }

    async fn store(&self) -> Result<Arc<Store>> {
        self.live.open_store(&self.config, &self.source).await
    }

    fn watermark(&self, epoch: Uuid, position: u64) -> Result<Vec<BootstrapWatermark>> {
        Ok(vec![BootstrapWatermark {
            producer: None,
            stream: self.stream.clone(),
            source_id: Some(self.source.clone()),
            sequence: position,
            position: Some(store::position(epoch, position)?),
        }])
    }

    /// Asks the current read to stop and joins its reader
    /// (`SnapshotWorker::stop`): a reader that failed was reported by its
    /// stream, and is not reported again; one still running at the timeout
    /// stays owned, for a later Stop. The stream's final join holds `runs`,
    /// so the read is cancelled first.
    async fn stop_reader(&self) -> Result<()> {
        self.reader.cancel();
        let _runs = self.runs.lock().await;
        self.reader.stop().await
    }

    /// Releases what the session holds.
    async fn release(&self) {
        let mut session = self.session.lock().await;
        session.prepared = false;
        if let Some(catch_up) = &session.catch_up {
            if let Some(hold) = &catch_up.hold {
                hold.lock_recover().take();
            }
        }
    }

    fn check_progress(&self) -> Result<Arc<drasi_plugin_sdk::contracts::SourceProgressSnapshot>> {
        let progress = self.progress.snapshot()?;
        anyhow::ensure!(
            progress.recovered && progress.failure.is_none(),
            "the GitHub paired bootstrap requires the subscriber's recovered progress"
        );
        Ok(progress)
    }

    async fn prepare_snapshot(&self, state: &dyn BootstrapState) -> Result<BootstrapPreparation> {
        let progress = self.check_progress()?;
        let handover = state
            .read()
            .await?
            .map(|bytes| serde_json::from_slice::<Handover>(&bytes))
            .transpose()
            .context("the GitHub bootstrap state is damaged")?;
        match &handover {
            Some(handover) => {
                anyhow::ensure!(
                    handover.version == HANDOVER_VERSION && handover.binding == self.binding,
                    "the GitHub snapshot's binding changed"
                );
                let checkpoint = store::checkpoint(&progress, &self.source, handover.epoch)?;
                anyhow::ensure!(
                    handover.completed == checkpoint.is_some()
                        && handover.completed == progress.bootstrap_complete,
                    "the GitHub handover and the subscriber's progress disagree; explicit recovery required"
                );
            }
            None => anyhow::ensure!(
                !progress.bootstrap_complete
                    && !progress
                        .checkpoints
                        .contains_key(&SourceProgressKey::Source(self.source.clone())),
                "the GitHub handover is missing"
            ),
        }
        let mut session = self.session.lock().await;
        self.ensure_active()?;
        session.handover = handover;
        session.prepared = true;
        session.catch_up = None;
        Ok(BootstrapPreparation::Ready)
    }

    async fn prepare_catch_up(
        &self,
        state: &dyn BootstrapState,
        after: &SourceCatchUp,
    ) -> Result<BootstrapPreparation> {
        self.check_progress()?;
        anyhow::ensure!(
            after.source == self.source,
            "the GitHub catch-up names another source"
        );
        let saved = state.read().await?;
        if let Some(bytes) = &saved {
            let handover: Handover =
                serde_json::from_slice(bytes).context("the GitHub bootstrap state is damaged")?;
            anyhow::ensure!(
                handover.version == HANDOVER_VERSION && handover.binding == self.binding,
                "the GitHub snapshot's binding changed"
            );
        }
        let (epoch, sequence) = store::position_of(
            after
                .position
                .as_deref()
                .context("the GitHub catch-up has no journal position")?,
        )?;
        anyhow::ensure!(
            sequence == after.sequence,
            "the GitHub catch-up's position does not match its sequence"
        );
        let mut session = self.session.lock().await;
        self.ensure_active()?;
        let store = self.store().await?;
        // A previous catch-up of this session lets its records go first.
        session.catch_up = None;
        let hold = (epoch == store.epoch())
            .then(|| store.hold(sequence))
            .flatten();
        let Some(hold) = hold else {
            return Ok(BootstrapPreparation::ResetRequired);
        };
        session.catch_up = Some(CatchUp {
            state: saved,
            epoch,
            after: sequence,
            head: store.bounds().head,
            hold: Some(Arc::new(Mutex::new(Some(hold)))),
        });
        session.prepared = true;
        Ok(BootstrapPreparation::Ready)
    }

    /// The snapshot: what the source holds at its journal head, after a
    /// fresh read of GitHub while the source runs.
    async fn read_snapshot(&self, state: &dyn BootstrapState) -> Result<BootstrapSnapshot> {
        let mut session = self.session.lock().await;
        self.ensure_active()?;
        let store = self.store().await?;
        anyhow::ensure!(session.prepared, "the GitHub snapshot was not prepared");
        let handover = match session.handover.clone() {
            Some(handover) => {
                anyhow::ensure!(
                    !handover.completed,
                    "a completed GitHub initialization requires explicit retirement, not replacement"
                );
                handover
            }
            None => Handover {
                version: HANDOVER_VERSION,
                epoch: store.epoch(),
                binding: self.binding.clone(),
                completed: false,
                position: 0,
            },
        };
        // The intent is saved before reading.
        state
            .write(Bytes::from(serde_json::to_vec(&handover)?))
            .await?;
        if let Some(engine) = self.live.engine() {
            let timeout = Duration::from_millis(self.config.snapshot_read_timeout_ms);
            let read = tokio::select! {
                biased;
                _ = self.retired.0.cancelled() => return Err(LifecycleError::cancelled().into()),
                read = tokio::time::timeout(timeout, engine.read_fresh()) => read,
            };
            match read {
                Ok(Ok(())) => {}
                Ok(Err(error)) => log::warn!(
                    "GitHub: the snapshot's read of the repositories failed; it holds what the \
                     source last read: {error:#}"
                ),
                Err(_) => log::warn!(
                    "GitHub: the snapshot's read of the repositories did not finish within {}ms; \
                     it holds what the source last read",
                    self.config.snapshot_read_timeout_ms
                ),
            }
        }
        // The reader streams the state at the journal head; the head is the
        // handover, known as soon as the reader's transaction begins.
        let _runs = self.runs.lock().await;
        self.ensure_active()?;
        let (sender, receiver) = mpsc::channel(READ_AHEAD);
        let (head_sender, head) = oneshot::channel();
        let limit = self.read_deadline;
        let (labels, deadline) = (self.labels.clone(), read_deadline(limit)?);
        let runtime = tokio::runtime::Handle::current();
        let run = {
            let store = store.clone();
            self.reader
                .spawn_blocking(move |stop| {
                    let mut late = false;
                    let complete = store.snapshot_each(
                        labels.as_ref(),
                        |head| {
                            let _ = head_sender.send(head);
                        },
                        |element, changed_at| {
                            send(
                                &runtime,
                                &sender,
                                &stop,
                                deadline,
                                &mut late,
                                Item::Element(element, changed_at),
                            )
                        },
                    )?;
                    late_error(late, limit)?;
                    Ok(complete)
                })
                .await?
        };
        let head = match head.await {
            Ok(head) => head,
            Err(_) => {
                return Err(self
                    .reader
                    .join()
                    .await
                    .err()
                    .unwrap_or_else(|| anyhow::anyhow!("the GitHub snapshot reader stopped")))
            }
        };
        session.handover = Some(Handover {
            epoch: store.epoch(),
            completed: true,
            position: head,
            ..handover
        });
        let finished = Arc::new(AtomicBool::new(false));
        session.finished = finished.clone();
        Ok(self.stream(receiver, run, finished, None))
    }

    /// The stream of `run`, which yields its records once its reader has
    /// read them and completes only after its reader finished.
    fn stream(
        &self,
        receiver: mpsc::Receiver<Item>,
        run: SnapshotRun,
        finished: Arc<AtomicBool>,
        hold: Option<Arc<Mutex<Option<Hold>>>>,
    ) -> BootstrapSnapshot {
        let reader = Reader {
            receiver,
            worker: self.reader.clone(),
            runs: self.runs.clone(),
            run,
            finished,
            namespace: self.source.as_str().to_owned(),
            stream: self.stream.clone(),
            emitted: 0,
            hold,
        };
        let changes: Changes = Box::pin(futures::stream::try_unfold(
            reader,
            |mut reader| async move { Ok(reader.next().await?.map(|change| (change, reader))) },
        ));
        BootstrapSnapshot {
            changes,
            watermarks: Vec::new(),
        }
    }

    /// A returning subscriber's records after its position, through the
    /// head when the catch-up was prepared, read page by page while they are
    /// held for it.
    async fn read_catch_up(&self) -> Result<BootstrapSnapshot> {
        let mut session = self.session.lock().await;
        self.ensure_active()?;
        let store = self.store().await?;
        let catch_up = session
            .catch_up
            .as_ref()
            .context("the GitHub catch-up was not prepared")?;
        anyhow::ensure!(
            catch_up.epoch == store.epoch(),
            "the GitHub journal changed during the catch-up"
        );
        let hold = catch_up
            .hold
            .clone()
            .context("the GitHub catch-up was released")?;
        let (mut after, head) = (catch_up.after, catch_up.head);
        let _runs = self.runs.lock().await;
        self.ensure_active()?;
        let (sender, receiver) = mpsc::channel(READ_AHEAD);
        let limit = self.read_deadline;
        let deadline = read_deadline(limit)?;
        let runtime = tokio::runtime::Handle::current();
        let held = hold.clone();
        let run = self
            .reader
            .spawn_blocking(move |stop| {
                let mut late = false;
                while after < head {
                    anyhow::ensure!(
                        held.lock_recover().is_some(),
                        "the GitHub catch-up was stopped"
                    );
                    let page = store.records(after, head, CATCH_UP_PAGE)?;
                    anyhow::ensure!(!page.is_empty(), "the GitHub catch-up has a gap");
                    for record in page {
                        anyhow::ensure!(
                            record.sequence == after + 1,
                            "the GitHub catch-up has a gap"
                        );
                        after = record.sequence;
                        if !send(
                            &runtime,
                            &sender,
                            &stop,
                            deadline,
                            &mut late,
                            Item::Record(record),
                        ) {
                            late_error(late, limit)?;
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            })
            .await?;
        // This run's completion; a stale stream cannot mark a later one done.
        let finished = Arc::new(AtomicBool::new(false));
        session.finished = finished.clone();
        Ok(self.stream(receiver, run, finished, Some(hold)))
    }
}

/// What a reader hands its stream.
enum Item {
    /// A snapshot's element, with when it last changed.
    Element(drasi_github_common::model::GraphElement, u64),
    /// A catch-up's journal record.
    Record(store::JournalRecord),
}

/// When a read started now, and given `limit`, must be done by.
fn read_deadline(limit: Duration) -> Result<std::time::Instant> {
    std::time::Instant::now()
        .checked_add(limit)
        .context("the GitHub snapshot's deadline is not representable")
}

fn late_error(late: bool, limit: Duration) -> Result<()> {
    anyhow::ensure!(
        !late,
        "the GitHub snapshot was not read within {} seconds",
        limit.as_secs_f64()
    );
    Ok(())
}

/// Hands `item` to the stream, waiting while it is full, until the run is
/// stopped or its deadline passes (`late`). Answers whether to go on.
fn send(
    runtime: &tokio::runtime::Handle,
    sender: &mpsc::Sender<Item>,
    stop: &drasi_plugin_sdk::lifecycle::CancellationToken,
    deadline: std::time::Instant,
    late: &mut bool,
    item: Item,
) -> bool {
    if stop.is_cancelled() {
        return false;
    }
    let sent = runtime.block_on(async {
        tokio::select! {
            sent = sender.send(item) => Some(sent.is_ok()),
            _ = stop.cancelled() => Some(false),
            _ = tokio::time::sleep_until(deadline.into()) => None,
        }
    });
    sent.unwrap_or_else(|| {
        *late = true;
        false
    })
}

/// The stream side of one read.
struct Reader {
    receiver: mpsc::Receiver<Item>,
    worker: Arc<SnapshotWorker<bool>>,
    runs: Arc<tokio::sync::Mutex<()>>,
    run: SnapshotRun,
    finished: Arc<AtomicBool>,
    namespace: String,
    stream: StreamId,
    emitted: u64,
    /// A catch-up's hold on its records, released once they are all read.
    hold: Option<Arc<Mutex<Option<Hold>>>>,
}

impl Reader {
    /// A stopped or stale stream never reads, cancels or joins a later run.
    fn ensure_run(&self) -> Result<()> {
        anyhow::ensure!(
            self.worker.is_current(&self.run),
            "the GitHub snapshot was stopped"
        );
        Ok(())
    }

    async fn next(&mut self) -> Result<Option<ChangeEnvelope>> {
        self.ensure_run()?;
        match self.receiver.recv().await {
            Some(Item::Element(element, changed_at)) => {
                self.ensure_run()?;
                self.emitted += 1;
                // Each element at the time it last changed, as the live
                // stream gave it.
                Ok(Some(GraphChangeCodec::encode_change(
                    SourceChange::Insert {
                        element: element.to_element(&self.namespace, changed_at),
                    },
                    self.stream.clone(),
                    self.emitted,
                    None,
                )?))
            }
            Some(Item::Record(record)) => {
                self.ensure_run()?;
                Ok(Some(record.transaction.into_replay_envelope(
                    self.stream.clone(),
                    record.sequence,
                    record.sequence,
                    record.timestamp,
                )?))
            }
            None => {
                // The final join, serialized with Stop: completion only once
                // the reader finished, and read everything.
                let _runs = self.runs.lock().await;
                self.ensure_run()?;
                anyhow::ensure!(
                    self.worker.join().await?.unwrap_or(false),
                    "the GitHub snapshot did not complete"
                );
                if let Some(hold) = &self.hold {
                    // Done: the records are no longer held for this subscriber.
                    hold.lock_recover().take();
                }
                self.finished.store(true, Ordering::Release);
                Ok(None)
            }
        }
    }
}

impl Drop for Reader {
    /// A dropped stream stops its own run.
    fn drop(&mut self) {
        self.run.cancel();
    }
}

#[async_trait]
impl DurableBootstrapProvider for Provider {
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }

    async fn prepare(&self, state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        self.ensure_active()?;
        let state = state.context("the GitHub paired bootstrap requires its query-owned state")?;
        match &self.after {
            Some(after) => self.prepare_catch_up(state, after).await,
            None => self.prepare_snapshot(state).await,
        }
    }

    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }

    async fn snapshot(&self, state: Option<&dyn BootstrapState>) -> Result<BootstrapSnapshot> {
        let state = state.context("the GitHub paired bootstrap requires its query-owned state")?;
        self.ensure_source_owner()?;
        match self.after {
            Some(_) => self.read_catch_up().await,
            None => self.read_snapshot(state).await,
        }
    }

    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.ensure_active()?;
        let session = self.session.lock().await;
        anyhow::ensure!(
            session.finished.load(Ordering::Acquire),
            "the GitHub snapshot is incomplete"
        );
        if let Some(catch_up) = &session.catch_up {
            return self.watermark(catch_up.epoch, catch_up.head);
        }
        let handover = session
            .handover
            .as_ref()
            .filter(|handover| handover.completed)
            .context("the GitHub snapshot is incomplete")?;
        self.watermark(handover.epoch, handover.position)
    }

    fn completion_state(&self) -> Result<Option<Bytes>> {
        self.ensure_active()?;
        let session = self
            .session
            .try_lock()
            .context("the GitHub snapshot is still running")?;
        anyhow::ensure!(
            session.finished.load(Ordering::Acquire),
            "the GitHub snapshot is incomplete"
        );
        if let Some(catch_up) = &session.catch_up {
            return Ok(catch_up.state.clone());
        }
        let handover = session
            .handover
            .as_ref()
            .filter(|handover| handover.completed)
            .context("the GitHub snapshot is incomplete")?;
        Ok(Some(Bytes::from(serde_json::to_vec(handover)?)))
    }

    /// Stops the read in flight, if any, and joins its reader, then lets go
    /// of the records a catch-up held.
    async fn stop(&self) -> Result<()> {
        self.stop_reader().await?;
        self.release().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
