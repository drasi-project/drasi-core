// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The GitHub source component: its lifecycle, its workers and its output,
//! which replays the journal in order from where its subscribers stand.

use crate::{
    config::GitHubSourceConfig,
    dispatcher::{self, Job},
    engine::{Engine, StoreWork},
    listener::{self, Listener},
    store::{self, Release, Store},
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_github_common::{
    auth::HostCredentials, reader::Reader, GitHubClient, GitHubClientOptions, StaticToken,
    TokenProvider,
};
use drasi_network_common::{gate::RequestGate, server};
use drasi_plugin_sdk::contracts::runtime::{
    reconnect::Pacing,
    workers::{
        cancel_owned_worker, join_owned_worker_gracefully, spawn_component_worker, Shutdown,
        StopRequest, StopSignal, WorkerCleanupError,
    },
};
use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_plugin_sdk::contracts::telemetry::ExecutionScope;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, ComponentId, InputPositionPolicy, OutputEnvelope, PortId, SourceCatchUp,
    SourceFailure, SourceProgressView, StreamId,
};
use drasi_plugin_sdk::lifecycle::{
    DisposeContext, FailureKind, InitializeContext, LifecycleError, LifecycleResult, PauseContext,
    PauseControl, PauseGate, ResumeContext, StartContext, StopContext,
};
use drasi_plugin_sdk::types::interface::StorageDurability;
use drasi_plugin_sdk::{
    wire::Scope, ControlSender, CredentialService, PluginComponent, PluginSource,
};
use std::{
    collections::VecDeque,
    future::Future,
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch, Notify},
    task::JoinHandle,
    time::Instant,
};

#[cfg(test)]
mod tests;

/// Records read from the journal at once for output.
const OUTPUT_PAGE: usize = 32;
/// How often the progress view is consulted even without a change, so
/// retirement follows the output.
const FEEDBACK_INTERVAL: Duration = Duration::from_secs(1);
/// How long Stop waits for its workers when the Host gives no deadline.
const STOP_WAIT: Duration = Duration::from_secs(30);
/// The pacing of a whole read that keeps failing: 1 s, doubling to 5 min,
/// jittered.
const READ_RETRY: Pacing = Pacing::new(Duration::from_secs(1), Duration::from_secs(300));

/// What a source shares with its coordinator: the store and the running
/// engine.
pub(crate) struct Live {
    store: Mutex<Option<Arc<Store>>>,
    engine: Mutex<Option<Arc<Engine>>>,
    work: StoreWork,
    scope: Scope,
}

impl Live {
    pub(crate) fn new(scope: Scope) -> Self {
        Self {
            store: Mutex::default(),
            engine: Mutex::default(),
            work: StoreWork::default(),
            scope,
        }
    }

    pub(crate) fn store(&self) -> Option<Arc<Store>> {
        self.store.lock_recover().clone()
    }

    pub(crate) fn set_store(&self, store: Option<Arc<Store>>) {
        *self.store.lock_recover() = store;
    }

    /// The store, opened if neither the source nor its coordinator has it open.
    pub(crate) async fn open_store(
        &self,
        config: &GitHubSourceConfig,
        source: &ComponentId,
    ) -> Result<Arc<Store>> {
        if let Some(store) = self.store() {
            return Ok(store);
        }
        let (path, source, limit) = (
            config.path.clone(),
            source.clone(),
            config.max_journal_bytes,
        );
        let scope = self.scope.clone();
        let store = self
            .work
            .run(move || Store::open(&path, &source, &scope, limit))
            .await
            .context("the GitHub journal could not be opened")?;
        self.set_store(Some(store.clone()));
        Ok(store)
    }

    /// The running activation's engine.
    pub(crate) fn engine(&self) -> Option<Arc<Engine>> {
        self.engine.lock_recover().clone()
    }

    fn set_engine(&self, engine: Option<Arc<Engine>>) {
        *self.engine.lock_recover() = engine;
    }
}

/// A coordinated source's tie to its coordinator: the source's exclusive
/// ownership, and the coordinator's retirement.
pub(crate) struct SourceBinding {
    /// Held for the source's life: no other source takes the coordinator.
    pub(crate) _owner: Arc<tokio::sync::OwnedSemaphorePermit>,
    pub(crate) retired: crate::coordinator::Retired,
}

/// Where the output stands: the last record sent, and a generation that
/// changes when a re-read moves it back.
struct Emission {
    state: Mutex<(u64, u64)>,
    /// The generation a re-read moved the output to. A watch, so a waiting
    /// `next` misses no re-read that comes after it read the position.
    moved: watch::Sender<u64>,
}

impl Default for Emission {
    fn default() -> Self {
        Self {
            state: Mutex::default(),
            moved: watch::channel(0).0,
        }
    }
}

impl Emission {
    fn position(&self) -> (u64, u64) {
        *self.state.lock_recover()
    }

    fn reset(&self, sent: u64) {
        let mut state = self.state.lock_recover();
        *state = (sent, state.1 + 1);
    }

    /// Moves the output back to `sent` for a re-read.
    fn rewind(&self, sent: u64) {
        self.reset(sent);
        self.moved.send_replace(self.position().1);
    }

    /// Records that `sequence` was sent, unless the output moved meanwhile.
    fn advance(&self, generation: u64, sequence: u64) -> bool {
        let mut state = self.state.lock_recover();
        if state.1 != generation {
            return false;
        }
        state.0 = sequence;
        true
    }
}

/// One running activation: what Start started, owned until a Stop has
/// joined it, also after a Start that failed or was cancelled.
struct Activation {
    /// Gates every worker that reads GitHub or writes the journal on its own.
    pause: PauseControl,
    /// The activation's side of the source's stop signal.
    stop: StopRequest,
    workers: Vec<Worker>,
    engine: Arc<Engine>,
    gate: Arc<RequestGate>,
    appended: watch::Receiver<u64>,
    /// The output's re-reads, as `next` last saw them.
    moved: watch::Receiver<u64>,
    failure: Arc<Mutex<Option<anyhow::Error>>>,
    /// Wakes `next` for a failure; it keeps one wakeup for a `next` that is
    /// not waiting yet.
    failed: Arc<Notify>,
    paused: watch::Sender<bool>,
    /// The pause, as `next` last saw it.
    pause_seen: watch::Receiver<bool>,
    address: SocketAddr,
    buffer: VecDeque<(u64, OutputEnvelope)>,
    buffered_generation: u64,
}

/// A worker the activation owns until Stop has joined it.
struct Worker {
    name: &'static str,
    handle: Option<JoinHandle<()>>,
}

impl Activation {
    /// Reports a processing failure through `next`, once.
    fn fail(&self) -> impl Fn(anyhow::Error) + Clone + Send + Sync + 'static {
        let (failure, failed) = (self.failure.clone(), self.failed.clone());
        move |error: anyhow::Error| {
            failure.lock_recover().get_or_insert(error);
            failed.notify_one();
        }
    }

    /// Registers a worker in the component's scope. Its failure reaches
    /// `next`, once; the SDK reports a panic to the graph when it happens.
    fn spawn(
        &mut self,
        name: &'static str,
        work: impl Future<Output = Result<()>> + Send + 'static,
    ) {
        let (fail, stop) = (self.fail(), self.stop.clone());
        let handle = spawn_component_worker(async move {
            if let Err(error) = work.await {
                if stop.is_requested() {
                    log::debug!("GitHub: the {name} ended while stopping: {error:#}");
                } else {
                    fail(error.context(format!("the GitHub source's {name} failed")));
                }
            }
        });
        self.workers.push(Worker {
            name,
            handle: Some(handle),
        });
    }

    /// Joins every worker as `shutdown` asks, by `deadline`. A worker still
    /// running then stays owned, so a later Stop finishes it. A worker's
    /// earlier failure or panic was reported when it happened, and is not
    /// reported again.
    async fn join(
        &mut self,
        shutdown: Shutdown,
        deadline: Option<Instant>,
    ) -> Result<(), LifecycleError> {
        for worker in &mut self.workers {
            let timeout = deadline.map_or(STOP_WAIT, |deadline| {
                deadline.saturating_duration_since(Instant::now())
            });
            let joined = if shutdown == Shutdown::Abort {
                cancel_owned_worker(&mut worker.handle, timeout).await
            } else {
                join_owned_worker_gracefully(&mut worker.handle, timeout).await
            };
            match joined {
                Ok(_) => {}
                Err(error @ WorkerCleanupError::TimedOut { .. }) => {
                    return Err(LifecycleError::retryable(
                        anyhow::Error::new(error).context(format!(
                            "the GitHub source's {} was still running at the stop deadline",
                            worker.name
                        )),
                    ))
                }
                Err(WorkerCleanupError::Join(error)) => {
                    log::debug!("GitHub: the {} had already panicked: {error}", worker.name);
                }
            }
        }
        self.workers.clear();
        Ok(())
    }
}

/// The GitHub source.
pub struct GitHubSource {
    descriptor: ComponentDescriptor,
    config: GitHubSourceConfig,
    stream: StreamId,
    progress: SourceProgressView,
    positions: Arc<InputPositionPolicy>,
    credentials: Option<CredentialService>,
    control: ControlSender,
    live: Arc<Live>,
    binding: Option<SourceBinding>,
    emission: Arc<Emission>,
    transport: Arc<AtomicU64>,
    /// The store work of every activation: Stop waits for its own, and Start
    /// for any a failed Start left.
    work: StoreWork,
    /// Asks the workers to stop: armed at each Start, sent by Stop.
    stop: StopSignal,
    activation: Option<Activation>,
}

impl GitHubSource {
    pub(crate) fn new(
        descriptor: ComponentDescriptor,
        config: GitHubSourceConfig,
        progress: SourceProgressView,
        credentials: Option<CredentialService>,
        control: ControlSender,
        live: Arc<Live>,
        binding: Option<SourceBinding>,
    ) -> Result<Self> {
        anyhow::ensure!(
            config.token.is_some() || credentials.is_some(),
            drasi_plugin_sdk::contracts::ConfigurationRefusal::at(
                "token",
                "the GitHub source needs a token, or an identity provider to issue its tokens"
            )
        );
        let id = descriptor.id().clone();
        let work = live.work.clone();
        Ok(Self {
            stream: config.stream.clone(),
            positions: store::position_policy(&id),
            descriptor,
            config,
            progress,
            credentials,
            control,
            live,
            binding,
            emission: Arc::default(),
            transport: Arc::default(),
            work,
            stop: StopSignal::default(),
            activation: None,
        })
    }

    /// The listener's bound address while running (useful with port 0).
    pub fn bound_address(&self) -> Option<SocketAddr> {
        self.activation
            .as_ref()
            .map(|activation| activation.address)
    }

    fn ensure_coordinator(&self) -> Result<()> {
        match &self.binding {
            Some(binding) => binding.retired.ensure_active(),
            None => Ok(()),
        }
    }

    fn tokens(&self, options: &GitHubClientOptions) -> Arc<dyn TokenProvider> {
        match (&self.config.token, &self.credentials) {
            (Some(token), _) => Arc::new(StaticToken::new(token.expose())),
            (None, Some(service)) => {
                Arc::new(HostCredentials::new(service.clone(), &options.api_url))
            }
            // `new` refuses a source with neither.
            (None, None) => Arc::new(StaticToken::new("")),
        }
    }

    async fn start_activation(&mut self) -> Result<()> {
        self.ensure_coordinator()?;
        self.work.idle().await;
        let snapshot = self.progress.wait_ready().await?;
        self.transport.fetch_max(
            snapshot
                .transport_sequences
                .get(&self.stream)
                .copied()
                .unwrap_or(0),
            Ordering::Relaxed,
        );
        let store = self
            .live
            .open_store(&self.config, self.descriptor.id())
            .await?;
        let bounds = store.bounds();
        let resume = match store::checkpoint(&snapshot, self.descriptor.id(), store.epoch())? {
            Some(position) if position > bounds.head => {
                return Err(SourceFailure::PositionUnavailable(format!(
                    "the subscribers' position {position} is past the GitHub journal's head {}",
                    bounds.head
                ))
                .into())
            }
            // A subscriber behind the retired records catches up or resets on its own.
            Some(position) => position.max(bounds.retired),
            None => bounds.retired,
        };
        self.emission.reset(resume);
        let mut options = GitHubClientOptions::for_api(&self.config.api_url)?;
        options.timeout = Duration::from_millis(self.config.api_timeout_ms);
        options.max_pages = usize::try_from(self.config.max_pages).unwrap_or(usize::MAX);
        let tokens = self.tokens(&options);
        let reader = Reader::new(GitHubClient::new(options, tokens)?);
        let (jobs, inbox) = mpsc::unbounded_channel::<Job>();
        let engine = Arc::new(Engine::new(
            store.clone(),
            self.config.clone(),
            reader,
            jobs,
            self.work.clone(),
        ));
        let pending = {
            let store = store.clone();
            self.work.run(move || store.pending()).await?
        };
        let address = SocketAddr::new(self.config.host.parse()?, self.config.port);
        let tcp = tokio::net::TcpListener::bind(address)
            .await
            .with_context(|| format!("the GitHub webhook listener cannot bind {address}"))?;
        let address = tcp.local_addr()?;
        let tls = match (
            &self.config.tls_certificate_pem,
            &self.config.tls_private_key_pem,
        ) {
            (Some(certificate), Some(key)) => Some(
                drasi_network_common::config::TlsMaterial {
                    certificate_pem: certificate.clone(),
                    private_key_pem: key.clone(),
                    client_ca_pem: None,
                }
                .server_config(vec![b"h2".to_vec(), b"http/1.1".to_vec()])?,
            ),
            _ => None,
        };
        let gate = Arc::new(RequestGate::new());
        let paused = watch::channel(false).0;
        // From here the activation owns what it starts: a Start that fails or
        // is cancelled leaves it for the Stop that follows.
        let activation = self.activation.insert(Activation {
            pause: PauseControl::new(),
            stop: self.stop.arm(),
            workers: Vec::new(),
            appended: engine.appended(),
            moved: self.emission.moved.subscribe(),
            engine: engine.clone(),
            gate: gate.clone(),
            failure: Arc::default(),
            failed: Arc::new(Notify::new()),
            pause_seen: paused.subscribe(),
            paused,
            address,
            buffer: VecDeque::new(),
            buffered_generation: 0,
        });
        let stop = activation.stop.clone();
        // The listener. Its requests run in the component's telemetry scope,
        // captured where the worker runs; a draining Stop lets the deliveries
        // being admitted finish.
        {
            let (engine, gate, stop) = (engine.clone(), gate.clone(), stop.clone());
            let path = self.config.webhook_path.clone();
            let options = server::ServerOptions {
                tls,
                max_connections: usize::try_from(self.config.max_connections).unwrap_or(1),
                header_read_timeout: Duration::from_millis(self.config.header_read_timeout_ms),
            };
            activation.spawn("webhook listener", async move {
                let router = listener::router(
                    Arc::new(Listener {
                        engine,
                        gate,
                        stop: stop.clone(),
                        telemetry: ExecutionScope::capture(),
                    }),
                    &path,
                );
                let mut requested = stop;
                server::serve(
                    tcp,
                    router,
                    async move {
                        requested.requested().await;
                    },
                    options,
                )
                .await
            });
        }
        // The reads deliveries owe.
        let dispatcher_gate = activation.pause.gate();
        activation.spawn(
            "read dispatcher",
            dispatcher::run(
                engine.clone(),
                inbox,
                dispatcher_gate,
                stop.clone(),
                pending,
            ),
        );
        // Reading every repository at start, then whenever a delivery log has a gap.
        let (gaps, gap_requests) = mpsc::unbounded_channel::<()>();
        if self.config.read_on_start {
            let _ = gaps.send(());
        }
        let reader_gate = activation.pause.gate();
        activation.spawn(
            "repository reader",
            read_on_request(engine.clone(), gap_requests, reader_gate, stop.clone()),
        );
        // The delivery logs.
        if self.config.delivery_logs.is_empty() {
            log::info!(
                "GitHub: no delivery log is configured; deliveries GitHub fails to make are not recovered"
            );
        } else {
            let engine = engine.clone();
            let logs = self.config.delivery_logs.clone();
            let log_gate = activation.pause.gate();
            activation.spawn(
                "delivery-log reader",
                periodically(
                    log_gate,
                    stop.clone(),
                    self.work.clone(),
                    Duration::from_millis(self.config.delivery_check_interval_ms),
                    false,
                    move || {
                        let (engine, logs, gaps) = (engine.clone(), logs.clone(), gaps.clone());
                        async move {
                            for log in &logs {
                                match engine.check_delivery_log(log).await {
                                    Ok(true) => {
                                        let _ = gaps.send(());
                                    }
                                    Ok(false) => {}
                                    Err(error) => log::warn!(
                                        "GitHub: delivery log {} could not be read: {error:#}",
                                        log.key()
                                    ),
                                }
                            }
                        }
                    },
                ),
            );
        }
        // Retention.
        {
            let engine = engine.clone();
            let retention_gate = activation.pause.gate();
            activation.spawn(
                "retention",
                periodically(
                    retention_gate,
                    stop.clone(),
                    self.work.clone(),
                    Duration::from_millis(self.config.retention_check_interval_ms),
                    true,
                    move || {
                        let engine = engine.clone();
                        async move {
                            if let Err(error) = engine.end_retention().await {
                                log::warn!("GitHub: retention failed, will retry: {error:#}");
                            }
                        }
                    },
                ),
            );
        }
        // Following the subscribers' progress: retire, re-read, release. It
        // only keeps the journal's history in step with the subscribers, like
        // a database source's standby feedback, so a Pause does not stop it.
        {
            let limit = self
                .config
                .stopped_history_limit_bytes
                .unwrap_or(self.config.max_journal_bytes);
            let following = follow_progress(
                self.progress.clone(),
                engine.clone(),
                self.emission.clone(),
                stop,
                self.descriptor.id().clone(),
                limit,
                snapshot.reread_generation,
            );
            activation.spawn("progress follower", async move {
                following
                    .await
                    .context("the GitHub source lost its subscribers' progress")
            });
        }
        self.live.set_engine(Some(engine));
        log::info!("GitHub source listening on {address}");
        self.ensure_coordinator()
    }
}

/// Runs `work` every `interval` (after the first wait when `wait_first`),
/// until the activation stops. A Pause interrupts the work or the wait, and
/// is acknowledged once the journal writes the interrupted work started
/// have committed; the work runs again after Resume.
async fn periodically<W, F>(
    mut gate: PauseGate,
    mut stop: StopRequest,
    journal: StoreWork,
    interval: Duration,
    mut wait_first: bool,
    work: W,
) -> Result<()>
where
    W: Fn() -> F + Send + 'static,
    F: std::future::Future<Output = ()> + Send,
{
    loop {
        if !gate.wait_running().await {
            return Ok(());
        }
        if wait_first {
            tokio::select! {
                _ = stop.requested() => return Ok(()),
                _ = gate.pause_requested() => continue,
                _ = tokio::time::sleep(interval) => {}
            }
        }
        wait_first = true;
        tokio::select! {
            _ = stop.aborted() => return Ok(()),
            _ = pause_in_flight(&mut gate) => {
                journal.idle().await;
                wait_first = false;
            }
            _ = work() => {}
        }
    }
}

/// Closing a gate stops scheduling, not a unit already being drained.
async fn pause_in_flight(gate: &mut PauseGate) {
    gate.pause_requested().await;
    if !gate.is_pause_requested() {
        std::future::pending::<()>().await;
    }
}

/// Reads every served repository when asked (at start, and when a delivery
/// log no longer reaches its cursor), retrying with jittered backoff until
/// it succeeds. A Pause interrupts the read, which runs again after Resume.
async fn read_on_request(
    engine: Arc<Engine>,
    mut requests: mpsc::UnboundedReceiver<()>,
    mut gate: PauseGate,
    mut stop: StopRequest,
) -> Result<()> {
    let mut requested = false;
    let mut pacing = READ_RETRY;
    loop {
        if !gate.wait_running().await {
            return Ok(());
        }
        if !requested {
            tokio::select! {
                _ = stop.requested() => return Ok(()),
                _ = gate.pause_requested() => continue,
                request = requests.recv() => match request {
                    Some(()) => requested = true,
                    None => return Ok(()),
                },
            }
            while requests.try_recv().is_ok() {}
        }
        let failed = tokio::select! {
            _ = stop.aborted() => return Ok(()),
            _ = pause_in_flight(&mut gate) => {
                engine.work.idle().await;
                continue;
            }
            result = engine.read_repositories() => match result {
                Ok(()) => {
                    requested = false;
                    pacing.succeeded();
                    continue;
                }
                Err(error) => error,
            },
        };
        let delay = pacing.failed();
        log::warn!("GitHub: reading the repositories failed, will retry in {delay:?}: {failed:#}");
        tokio::select! {
            _ = stop.requested() => return Ok(()),
            _ = gate.pause_requested() => {}
            _ = tokio::time::sleep(delay) => {}
        }
    }
}

/// Follows the source's port view: retires what every subscriber that
/// holds the history handled, moves the output back for a re-read, and
/// releases history beyond the limit while no subscriber holds it. The
/// store keeps what catch-ups still read.
async fn follow_progress(
    progress: SourceProgressView,
    engine: Arc<Engine>,
    emission: Arc<Emission>,
    mut stop: StopRequest,
    source: ComponentId,
    limit: u64,
    mut rereads: u64,
) -> Result<()> {
    let store = &engine.store;
    let mut updates = progress.subscribe()?;
    loop {
        let snapshot = updates.snapshot()?;
        if snapshot.failure.is_none() {
            let confirmed = store::checkpoint(&snapshot, &source, store.epoch())?;
            let (sent, _) = emission.position();
            if snapshot.reread_generation > rereads {
                rereads = snapshot.reread_generation;
                if let Some(position) = confirmed.filter(|position| *position < sent) {
                    if position >= store.bounds().retired {
                        log::info!("GitHub source re-reads its journal after {position}");
                        emission.rewind(position);
                    }
                }
            }
            let (cap, _) = emission.position();
            let unheld = snapshot.ready && snapshot.history_unheld;
            store.set_release(Release { unheld, cap });
            let store = store.clone();
            engine
                .work
                .run(move || -> Result<()> {
                    if let Some(confirmed) = confirmed.filter(|_| snapshot.ready) {
                        store.retire(confirmed.min(cap))?;
                    }
                    if unheld {
                        store.release_to(limit, cap)?;
                    }
                    Ok(())
                })
                .await?;
        }
        tokio::select! {
            _ = stop.requested() => return Ok(()),
            changed = updates.changed() => changed?,
            _ = tokio::time::sleep(FEEDBACK_INTERVAL) => {}
        }
    }
}

#[async_trait]
impl PluginComponent for GitHubSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.config)?)
    }

    fn input_position_policy(&self) -> Option<Arc<InputPositionPolicy>> {
        Some(self.positions.clone())
    }

    /// Checks that the journal's directory exists. Opens nothing.
    async fn initialize(&mut self, _ctx: &InitializeContext) -> LifecycleResult {
        if let Some(parent) = self
            .config
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            if !parent.is_dir() {
                return Err(anyhow::anyhow!(
                    "the GitHub journal's directory {} does not exist",
                    parent.display()
                )
                .into());
            }
        }
        Ok(())
    }

    /// Waits for the subscribers' progress, opens the journal, binds the
    /// listener and starts the workers, within the Host's deadline and
    /// cancellation. A Start that fails or is cancelled after it started
    /// workers keeps them owned, and the Stop that follows joins them, so
    /// the object starts again cleanly.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.activation.is_some() {
            return Err(anyhow::anyhow!(
                "the GitHub source requires a Stop before it starts again"
            )
            .into());
        }
        // A recreated source continues the numbering its port carried in
        // this process, above what the subscribers confirmed.
        if let Some(floor) = ctx.output_sequence_floors().get(&PortId::output()) {
            self.transport.fetch_max(*floor, Ordering::Relaxed);
        }
        ctx.scope()
            .run(async { self.start_activation().await.map_err(LifecycleError::from) })
            .await?;
        let _ = self.control.ready();
        Ok(())
    }

    /// Refuses new deliveries (503 with `Retry-After`) and returns once the
    /// deliveries being admitted are committed and every worker that reads
    /// GitHub or writes the journal is at a boundary: the reads in flight
    /// finished and their journal writes committed. No output is sent until
    /// Resume. The progress follower keeps the journal's history in step
    /// with the subscribers meanwhile. A cancelled or expired Pause leaves
    /// the source running as before.
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        let Some(activation) = &self.activation else {
            return Ok(());
        };
        activation
            .gate
            .pause(ctx.cancellation(), ctx.deadline(), || {})
            .await?;
        if let Err(error) = activation
            .pause
            .pause(ctx.deadline(), ctx.cancellation())
            .await
        {
            activation.gate.resume();
            return Err(error);
        }
        activation.paused.send_replace(true);
        Ok(())
    }

    /// Reopens what Pause closed: deliveries, the workers and the output.
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        if let Some(activation) = &self.activation {
            activation.paused.send_replace(false);
            activation.pause.resume();
            activation.gate.resume();
        }
        Ok(())
    }

    /// Stops the listener and the workers. `Drain` lets the deliveries being
    /// admitted and reads in flight finish; `Abort` cancels them. Each unapplied
    /// read stays owed in the journal for the next activation. A stopped worker
    /// dropped its wait for its journal work, not the work, so Stop also waits
    /// for that. On expiry the
    /// error is retryable and the workers stay owned until a later Stop. A
    /// worker's earlier failure was reported through `next`, and is not
    /// reported again.
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        if let Some(activation) = &mut self.activation {
            let shutdown = self.stop.stop(ctx.mode());
            activation.pause.close();
            activation.paused.send_replace(false);
            activation.gate.resume();
            ctx.scope()
                .run(activation.join(shutdown, ctx.deadline()))
                .await?;
            activation.engine.close();
        }
        ctx.scope()
            .run(async {
                self.work.idle().await;
                Ok::<_, LifecycleError>(())
            })
            .await
            .map_err(|error| match error.kind() {
                FailureKind::Transient => {
                    LifecycleError::retryable(error.into_source().context(
                        "the GitHub journal's work was still running at the stop deadline",
                    ))
                }
                _ => error,
            })?;
        self.live.set_engine(None);
        self.activation = None;
        Ok(())
    }

    /// Under `Erase`, deletes the journal file this source created, once the
    /// process's store of it has closed (its last holders let go in moments;
    /// the wait ends at the deadline). A missing file, or one another source
    /// created, is success.
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        ctx.scope()
            .run(async {
                self.work.idle().await;
                Ok::<_, LifecycleError>(())
            })
            .await?;
        self.live.set_engine(None);
        self.live.set_store(None);
        if !ctx.erases_owned_state() {
            return Ok(());
        }
        let path = self.config.path.clone();
        let source = self.descriptor.id().clone();
        let scope = self.live.scope.clone();
        // The journal's last holders, such as work a failed Start left, let
        // go in moments.
        let wait = ctx
            .scope()
            .remaining()
            .map_or(store::CLOSE_WAIT, |left| left.min(store::CLOSE_WAIT));
        let work = self.work.clone();
        let erased = ctx
            .scope()
            .run(async move {
                work.run(move || store::erase(&path, &source, &scope, wait))
                    .await
                    .map_err(|error| LifecycleError::new(FailureKind::Transient, error))
            })
            .await?;
        if !erased {
            log::info!(
                "GitHub: no journal of this source at {}; erase left nothing to remove",
                self.config.path.display()
            );
        }
        Ok(())
    }
}

/// Whether the journal still holds every record after a returning
/// subscriber's position. It reads the store's published bounds, opening the
/// store if the source has not, and never waits on the source's processing.
struct RereadCheck {
    live: Arc<Live>,
    config: GitHubSourceConfig,
    source: ComponentId,
}

#[async_trait]
impl drasi_plugin_sdk::SourceRereadCheck for RereadCheck {
    async fn can_reread(&self, after: &SourceCatchUp) -> Result<bool> {
        let Some(position) = after.position.as_deref() else {
            return Ok(false);
        };
        let Ok((epoch, sequence)) = store::position_of(position) else {
            return Ok(false);
        };
        let store = self.live.open_store(&self.config, &self.source).await?;
        let bounds = store.bounds();
        Ok(epoch == bounds.epoch && sequence >= bounds.retired && sequence <= bounds.head)
    }
}

/// The domain model's schema: fixed, so obtaining and reading it does no
/// I/O and never waits on the source.
struct DomainSchema;

#[async_trait]
impl drasi_plugin_sdk::contracts::SourceSchemaReader for DomainSchema {
    async fn describe_schema(
        &self,
    ) -> Result<Option<drasi_plugin_sdk::types::schema::SourceSchema>> {
        Ok(Some(drasi_github_common::schema::source_schema()))
    }
}

#[async_trait]
impl PluginSource for GitHubSource {
    fn source_schema_reader(
        &self,
    ) -> Option<Arc<dyn drasi_plugin_sdk::contracts::SourceSchemaReader>> {
        Some(Arc::new(DomainSchema))
    }

    fn reread_check(&self) -> Option<Arc<dyn drasi_plugin_sdk::SourceRereadCheck>> {
        Some(Arc::new(RereadCheck {
            live: self.live.clone(),
            config: self.config.clone(),
            source: self.descriptor.id().clone(),
        }))
    }

    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }

    fn replay_retention(&self) -> Option<(StorageDurability, ComponentId)> {
        Some((
            StorageDurability::LOCAL_PROCESS_RESTART,
            self.progress.component_id().clone(),
        ))
    }

    /// The next journal record after the last one sent, as a replay
    /// envelope, once there is one and the source is not paused.
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        self.ensure_coordinator()?;
        let stream = self.stream.clone();
        let emission = self.emission.clone();
        let transport = self.transport.clone();
        let activation = self
            .activation
            .as_mut()
            .context("the GitHub source has not started")?;
        loop {
            if let Some(error) = activation.failure.lock_recover().take() {
                let _ = self.control.not_ready();
                return Err(error);
            }
            if activation.stop.is_requested() {
                anyhow::bail!("the GitHub source stopped");
            }
            // Each signal is marked seen before what it signals is read, so
            // a change after the read wakes the wait below.
            activation.moved.borrow_and_update();
            activation.appended.borrow_and_update();
            let (sent, generation) = emission.position();
            if !*activation.pause_seen.borrow_and_update() {
                if activation.buffered_generation != generation {
                    activation.buffer.clear();
                    activation.buffered_generation = generation;
                }
                if activation
                    .buffer
                    .front()
                    .is_some_and(|(sequence, _)| *sequence <= sent)
                {
                    activation.buffer.retain(|(sequence, _)| *sequence > sent);
                }
                if let Some((sequence, envelope)) = activation.buffer.pop_front() {
                    if emission.advance(generation, sequence) {
                        return Ok(Some(envelope));
                    }
                    continue;
                }
                let head = activation.engine.store.bounds().head;
                if sent < head {
                    let store = activation.engine.store.clone();
                    let records = activation
                        .engine
                        .work
                        .run(move || store.records(sent, head, OUTPUT_PAGE))
                        .await?;
                    for record in records {
                        let envelope = record.transaction.into_replay_envelope(
                            stream.clone(),
                            record.sequence,
                            transport.fetch_add(1, Ordering::Relaxed) + 1,
                            record.timestamp,
                        )?;
                        activation.buffer.push_back((
                            record.sequence,
                            OutputEnvelope {
                                execution_context: Default::default(),
                                port: PortId::output(),
                                envelope,
                            },
                        ));
                    }
                    continue;
                }
            }
            tokio::select! {
                _ = activation.stop.requested() => {}
                _ = activation.failed.notified() => {}
                changed = activation.moved.changed() => { let _ = changed; }
                changed = activation.appended.changed() => { let _ = changed; }
                changed = activation.pause_seen.changed() => { let _ = changed; }
            }
        }
    }
}
