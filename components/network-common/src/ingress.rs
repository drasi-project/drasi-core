// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared source ingress runtime used by the HTTP and gRPC sources.
//!
//! [`SourceRuntime`] owns one listener activation: it binds in Start, gates
//! admission during Pause, and settles the listener in Stop according to the
//! requested [`StopMode`]. [`Ingress`] is the per-activation handle given to the
//! transport: it performs access control, admission and pause gating.
//!
//! Admission has two modes. Volatile mode queues envelopes for `next` and
//! assigns graph sequences locally. Durable mode commits through the host's
//! QoS admission service; standard routes use the source's own server-sequenced
//! producer (see [`crate::durable`]) and the session protocol remains available.

use crate::batching::adaptive::{AdaptiveBatchConfig, ThroughputMonitor};
use crate::batching::{AdaptiveBatchSettings, BatchLimit};
use crate::config::IngressConfig;
use crate::gate::RequestGate;
use crate::security::{Authenticator, RateLimiter};
use anyhow::{Context, Result};
use drasi_contracts::runtime::workers::{
    join_owned_worker_gracefully, spawn_owned_component_worker, WorkerCleanupError,
    WorkerCompletion,
};
use drasi_contracts::sync::RwLockExt;
use drasi_contracts::{
    ComponentDescriptor, ComponentId, GraphChangeCodec, GraphProducerIdentity,
    GraphProducerProgress, OutputEnvelope, PortId,
};
use drasi_core_types::models::SourceChange;
use drasi_plugin_sdk::lifecycle::{
    run_within, CancellationToken as LifecycleCancellation, LifecycleError, LifecycleResult,
    StopMode,
};
use drasi_plugin_sdk::telemetry::{ExecutionContext, ExecutionScope};
use drasi_plugin_sdk::Capabilities;
use drasi_plugin_sdk::{wire::Scope, HostAdmission};
use futures::FutureExt;
use std::{
    collections::VecDeque,
    future::Future,
    net::{IpAddr, SocketAddr},
    panic::AssertUnwindSafe,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, Mutex, OwnedRwLockReadGuard, OwnedSemaphorePermit, RwLock, Semaphore},
    task::JoinHandle,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

/// The capabilities of a network ingress source: management at every update
/// mode and Host source admission. It owns no state outside the Host, so it
/// declares no `erases_owned_state`. Its outputs carry
/// a producer identity that is new on every construction; bound admission
/// publishes under its durable identity instead.
pub fn source_capabilities() -> Capabilities {
    use drasi_contracts::ComponentUpdateMode;
    Capabilities {
        management: true,
        update_modes: vec![ComponentUpdateMode::InPlace, ComponentUpdateMode::Restart],
        services: drasi_plugin_sdk::HostServices {
            source_admission: true,
            ..Default::default()
        },
        ..Capabilities::default()
    }
}

/// Why the ingress refused or failed a request. Every transport maps a kind
/// to its protocol status the same way ([`IngressErrorKind::http_status`],
/// [`set_refusal_headers`], [`IngressErrorKind::rpc_code`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IngressErrorKind {
    /// The activation is stopping or stopped.
    Stopped,
    /// The source is paused; retry after resume.
    Paused,
    /// A concurrency or capacity bound was reached; retry later.
    Overloaded,
    /// The admission deadline elapsed before the work was accepted.
    Timeout,
    /// The client exceeded its rate limit.
    RateLimited,
    /// Missing or invalid credentials.
    Unauthorized,
    /// The request is malformed or not valid for this source.
    Invalid,
    /// The outcome of a durable write is unknown; the client may retry, and
    /// the retry may duplicate the uncertain event.
    Uncertain,
    /// The request failed for another reason.
    Failed,
}

/// A typed ingress failure with a client-safe message.
#[derive(Clone, Debug)]
pub struct IngressError {
    pub kind: IngressErrorKind,
    pub message: String,
}

impl IngressError {
    pub fn new(kind: IngressErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    pub fn stopped() -> Self {
        Self::new(IngressErrorKind::Stopped, "source stopped")
    }
    pub fn paused() -> Self {
        Self::new(
            IngressErrorKind::Paused,
            "source paused; retry after resume",
        )
    }
    pub fn invalid(message: impl std::fmt::Display) -> Self {
        Self::new(IngressErrorKind::Invalid, message.to_string())
    }
}

impl std::fmt::Display for IngressError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for IngressError {}

mod refusal;
#[cfg(feature = "grpc-listener")]
pub use refusal::grpc_status;
pub use refusal::{set_refusal_headers, TimeoutStatus, RETRY_AFTER_SECONDS};

/// A failed batch admission and the number of leading events accepted first.
#[derive(Debug)]
pub struct AdmitFailure {
    pub accepted: usize,
    pub error: IngressError,
}

impl AdmitFailure {
    pub(crate) fn before(error: IngressError) -> Self {
        Self { accepted: 0, error }
    }
}

/// Settings read per request, replaceable at a Pause boundary without
/// rebinding the listener.
#[derive(Debug)]
pub struct LiveSettings {
    pub timeout: Duration,
    pub max_message_bytes: usize,
    pub authenticator: Authenticator,
    pub rate_limiter: Option<RateLimiter>,
}

impl LiveSettings {
    pub fn from_config(config: &IngressConfig) -> Self {
        Self {
            timeout: config.timeout(),
            max_message_bytes: config.max_message_bytes,
            authenticator: Authenticator::new(config.security.auth_tokens.clone()),
            rate_limiter: config.security.rate_limit.map(RateLimiter::new),
        }
    }
}

/// A value shared with running request handlers and swapped atomically.
#[derive(Debug)]
pub struct Live<T>(std::sync::RwLock<Arc<T>>);

impl<T> Live<T> {
    pub fn new(value: T) -> Self {
        Self(std::sync::RwLock::new(Arc::new(value)))
    }
    /// The current value. A handler keeps the snapshot it loaded for the whole
    /// request, so a concurrent swap never mixes settings within one request.
    pub fn load(&self) -> Arc<T> {
        self.0.read_recover().clone()
    }
    pub fn store(&self, value: T) {
        let value = Arc::new(value);
        *self.0.write_recover() = value;
    }
}

pub struct Ingress {
    pub config: IngressConfig,
    pub source_id: ComponentId,
    /// Fired by every Stop: the listener stops accepting, new requests and
    /// admissions are refused and open streams end. Admissions already in
    /// flight keep running and are answered with their real outcome.
    pub shutdown: CancellationToken,
    /// Fired only by an aborting Stop (or when the activation is dropped):
    /// in-flight admissions stop waiting and answer that their outcome is
    /// uncertain.
    pub(crate) abort: CancellationToken,
    /// The component's telemetry binding with no inherited operation
    /// context; transports enter it with each request's propagated context.
    pub execution_scope: ExecutionScope,
    live: Arc<Live<LiveSettings>>,
    sender: Option<mpsc::Sender<OutputEnvelope>>,
    mode: AdmissionMode,
    requests: Arc<Semaphore>,
    /// Admissions hold a guard; Pause returns once they have settled.
    pause: RequestGate,
    pub(crate) implicit: Mutex<Option<crate::durable::ImplicitSession>>,
}

#[derive(Clone)]
enum AdmissionMode {
    Volatile {
        sequence: Arc<Mutex<u64>>,
        /// The output's construction scope and graph.
        scope: (String, String),
        /// The output's identity, with the incarnation the host assigned it
        /// at its first start.
        identity: Option<GraphProducerIdentity>,
    },
    Durable(HostAdmission),
}

fn output_port() -> &'static PortId {
    static PORT: OnceLock<PortId> = OnceLock::new();
    PORT.get_or_init(PortId::output)
}

impl Ingress {
    pub fn durable(&self) -> Option<&HostAdmission> {
        match &self.mode {
            AdmissionMode::Durable(service) => Some(service),
            AdmissionMode::Volatile { .. } => None,
        }
    }

    /// The current per-request settings.
    pub fn live(&self) -> Arc<LiveSettings> {
        self.live.load()
    }

    pub fn is_paused(&self) -> bool {
        self.pause.is_paused()
    }

    /// Per-client rate limit followed by the bearer-token check (when
    /// `token_protected`). The rate limit applies to every admitting request.
    pub fn authorize(
        &self,
        peer: Option<IpAddr>,
        authorization: Option<&str>,
        token_protected: bool,
    ) -> Result<(), IngressError> {
        let live = self.live();
        // Charge the rate budget first so failed authentication attempts are
        // limited too.
        self.rate_limit_with(&live, peer)?;
        if token_protected && !live.authenticator.authorize(authorization) {
            return Err(IngressError::new(
                IngressErrorKind::Unauthorized,
                "missing or invalid bearer token",
            ));
        }
        Ok(())
    }

    /// Charges one unit of the client's rate budget, for example per streamed message.
    pub fn rate_limit(&self, peer: Option<IpAddr>) -> Result<(), IngressError> {
        self.rate_limit_with(&self.live(), peer)
    }

    fn rate_limit_with(
        &self,
        live: &LiveSettings,
        peer: Option<IpAddr>,
    ) -> Result<(), IngressError> {
        match (&live.rate_limiter, peer) {
            (Some(limiter), Some(peer)) if !limiter.check(peer) => Err(IngressError::new(
                IngressErrorKind::RateLimited,
                "client rate limit exceeded",
            )),
            _ => Ok(()),
        }
    }

    /// Reserves one of `ingressCapacity` request slots, failing fast when the
    /// source is stopping or saturated. Pause does not refuse the slot: it
    /// gates data admission only, so health
    /// and producer-session metadata requests are answered while paused.
    pub fn request_permit(&self) -> Result<OwnedSemaphorePermit, IngressError> {
        if self.shutdown.is_cancelled() {
            return Err(IngressError::stopped());
        }
        self.requests.clone().try_acquire_owned().map_err(|_| {
            IngressError::new(
                IngressErrorKind::Overloaded,
                "concurrent-request limit reached",
            )
        })
    }

    /// Enters the admission section. Rejects immediately while paused; the
    /// guard keeps a concurrent Pause waiting until this admission settles.
    pub(crate) async fn enter_admission(&self) -> Result<OwnedRwLockReadGuard<()>, IngressError> {
        if self.shutdown.is_cancelled() {
            return Err(IngressError::stopped());
        }
        self.pause.enter().await.ok_or_else(IngressError::paused)
    }

    /// Resolves once Pause has been requested.
    pub(crate) fn pause_requested(&self) -> impl Future<Output = ()> + Send + 'static {
        self.pause.pause_requested()
    }

    /// Admits changes from a standard route: queued for `next` in volatile
    /// mode, or committed through the source's own durable producer.
    pub async fn admit(&self, changes: Vec<SourceChange>) -> Result<usize, AdmitFailure> {
        match &self.mode {
            AdmissionMode::Volatile {
                sequence, identity, ..
            } => {
                let identity = identity.as_ref().ok_or_else(|| {
                    AdmitFailure::before(IngressError::new(
                        IngressErrorKind::Failed,
                        "the source has not started: its output has no incarnation",
                    ))
                })?;
                self.admit_volatile(sequence, identity, changes).await
            }
            AdmissionMode::Durable(service) => self.admit_implicit(service, changes).await,
        }
    }

    /// Admits `changes` all-or-nothing, in order, with consecutive sequences.
    ///
    /// Queue capacity for every change is reserved before any sequence is
    /// assigned, so a refusal, timeout, Pause or Stop leaves none of them
    /// queued and the caller can undo whatever state produced them. A group
    /// larger than `ingressCapacity` can never be reserved and is refused as
    /// invalid. Available only in volatile mode: durable producer admission
    /// commits each change separately.
    pub async fn admit_all(&self, changes: Vec<SourceChange>) -> Result<(), IngressError> {
        let AdmissionMode::Volatile {
            sequence, identity, ..
        } = &self.mode
        else {
            return Err(IngressError::new(
                IngressErrorKind::Failed,
                "all-or-nothing admission requires volatile ingress",
            ));
        };
        let identity = identity.as_ref().ok_or_else(|| {
            IngressError::new(
                IngressErrorKind::Failed,
                "the source has not started: its output has no incarnation",
            )
        })?;
        if changes.is_empty() {
            return Ok(());
        }
        let count = changes.len();
        if count > self.config.ingress_capacity {
            return Err(IngressError::invalid(format!(
                "{count} changes exceed ingressCapacity {}",
                self.config.ingress_capacity
            )));
        }
        let _admission = self.enter_admission().await?;
        let sender = self.sender.as_ref().ok_or_else(|| {
            IngressError::new(IngressErrorKind::Failed, "volatile ingress is unavailable")
        })?;
        let execution_context = ExecutionContext::current();
        let submit = async {
            let mut sequence = sequence.lock().await;
            let first = *sequence;
            first.checked_add(count as u64).ok_or_else(|| {
                IngressError::new(IngressErrorKind::Failed, "ingress sequence exhausted")
            })?;
            let timestamp = Some(chrono::Utc::now());
            let mut envelopes = Vec::with_capacity(count);
            for (offset, change) in changes.into_iter().enumerate() {
                let next = first + offset as u64 + 1;
                let mut envelope = GraphChangeCodec::encode_change(
                    change,
                    self.config.stream.clone(),
                    next,
                    timestamp,
                )
                .map_err(IngressError::invalid)?;
                GraphProducerProgress::annotate(&mut envelope, identity, next).map_err(
                    |error| IngressError::new(IngressErrorKind::Failed, error.to_string()),
                )?;
                envelopes.push(envelope);
            }
            let permits = sender
                .reserve_many(count)
                .await
                .map_err(|_| IngressError::stopped())?;
            // No await between sequence assignment and enqueue: cancellation
            // while waiting for capacity cannot consume a sequence or queue a
            // partial group.
            *sequence = first + count as u64;
            for (permit, envelope) in permits.zip(envelopes) {
                permit.send(OutputEnvelope {
                    execution_context: execution_context.clone(),
                    port: output_port().clone(),
                    envelope,
                });
            }
            Ok::<(), IngressError>(())
        };
        let timeout = self.live().timeout;
        tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => Err(IngressError::stopped()),
            _ = self.pause_requested() => Err(IngressError::paused()),
            result = tokio::time::timeout(timeout, submit) => result
                .unwrap_or_else(|_| Err(IngressError::new(IngressErrorKind::Timeout, "ingress capacity/admission timeout"))),
        }
    }

    async fn admit_volatile(
        &self,
        sequence: &Mutex<u64>,
        identity: &GraphProducerIdentity,
        changes: Vec<SourceChange>,
    ) -> Result<usize, AdmitFailure> {
        let _admission = self.enter_admission().await.map_err(AdmitFailure::before)?;
        let sender = self.sender.as_ref().ok_or_else(|| {
            AdmitFailure::before(IngressError::new(
                IngressErrorKind::Failed,
                "volatile ingress is unavailable",
            ))
        })?;
        let mut accepted = 0;
        let execution_context = ExecutionContext::current();
        let submit = async {
            let mut sequence = sequence.lock().await;
            for change in changes {
                let permit = sender
                    .reserve()
                    .await
                    .map_err(|_| IngressError::stopped())?;
                let next = sequence.checked_add(1).ok_or_else(|| {
                    IngressError::new(IngressErrorKind::Failed, "ingress sequence exhausted")
                })?;
                let mut envelope = GraphChangeCodec::encode_change(
                    change,
                    self.config.stream.clone(),
                    next,
                    Some(chrono::Utc::now()),
                )
                .map_err(IngressError::invalid)?;
                GraphProducerProgress::annotate(&mut envelope, identity, next).map_err(
                    |error| IngressError::new(IngressErrorKind::Failed, error.to_string()),
                )?;
                // No await between sequence assignment and enqueue: cancellation
                // while waiting for capacity cannot consume an event sequence.
                *sequence = next;
                permit.send(OutputEnvelope {
                    execution_context: execution_context.clone(),
                    port: output_port().clone(),
                    envelope,
                });
                accepted += 1;
            }
            Ok::<(), IngressError>(())
        };
        let timeout = self.live().timeout;
        let result = tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => Err(IngressError::stopped()),
            _ = self.pause_requested() => Err(IngressError::paused()),
            result = tokio::time::timeout(timeout, submit) => result
                .unwrap_or_else(|_| Err(IngressError::new(IngressErrorKind::Timeout, "ingress capacity/admission timeout"))),
        };
        result
            .map(|()| accepted)
            .map_err(|error| AdmitFailure { accepted, error })
    }
}

struct Running {
    shutdown: CancellationToken,
    ingress: Arc<Ingress>,
    receiver: Option<mpsc::Receiver<OutputEnvelope>>,
    listener: RwLock<Option<JoinHandle<Result<()>>>>,
    /// The listener's failure was already logged and, with durable
    /// admission, reported to the graph.
    reported: Arc<AtomicBool>,
    adaptive: Option<AdaptiveRead>,
    address: SocketAddr,
    addresses: Vec<SocketAddr>,
}

struct AdaptiveRead {
    config: AdaptiveBatchConfig,
    monitor: ThroughputMonitor,
    pending: VecDeque<OutputEnvelope>,
    deadline: Option<Instant>,
    target: usize,
}

async fn receive_volatile(
    receiver: &mut mpsc::Receiver<OutputEnvelope>,
    adaptive: &mut Option<AdaptiveRead>,
) -> Option<OutputEnvelope> {
    let Some(batch) = adaptive else {
        return receiver.recv().await;
    };
    let deadline = match batch.deadline {
        Some(deadline) => deadline,
        None => {
            if let Some(ready) = batch.pending.pop_front() {
                return Some(ready);
            }
            batch.pending.push_back(receiver.recv().await?);
            let (target, wait) = batch.config.parameters(batch.monitor.throughput_level());
            batch.target = target;
            let deadline = Instant::now() + wait;
            batch.deadline = Some(deadline);
            deadline
        }
    };
    while batch.pending.len() < batch.target {
        match tokio::time::timeout_at(deadline, receiver.recv()).await {
            Ok(Some(envelope)) => batch.pending.push_back(envelope),
            Ok(None) | Err(_) => break,
        }
    }
    batch.monitor.record_batch(batch.pending.len());
    batch.deadline = None;
    batch.pending.pop_front()
}

impl Running {
    /// Joins the listener, retaining ownership on timeout or cancellation.
    /// `next` returns the listener's failure; Stop (`stopping`) does not
    /// report a failure again that the listener already reported, nor a
    /// panic the SDK reported when it happened.
    async fn join(&mut self, budget: Duration, stopping: bool) -> LifecycleResult {
        match join_owned_worker_gracefully(self.listener.get_mut(), budget).await {
            Ok(WorkerCompletion::Completed(Err(error)))
                if stopping && self.reported.load(Ordering::Acquire) =>
            {
                log::debug!("listener had already failed: {error:#}");
                Ok(())
            }
            Ok(WorkerCompletion::Completed(result)) => {
                result.context("listener failed")?;
                Ok(())
            }
            Ok(WorkerCompletion::Absent | WorkerCompletion::Cancelled) => Ok(()),
            Err(WorkerCleanupError::Join(error)) if stopping && error.is_panic() => {
                log::debug!("listener had already panicked: {error}");
                Ok(())
            }
            Err(error @ WorkerCleanupError::TimedOut { .. }) => Err(anyhow::Error::new(error)
                .context("listener is still draining")
                .into()),
            Err(error) => Err(anyhow::Error::new(error)
                .context("listener task failed")
                .into()),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.shutdown.cancel();
        self.ingress.abort.cancel();
        if let Some(receiver) = &mut self.receiver {
            receiver.close();
        }
        if let Some(listener) = self.listener.get_mut() {
            listener.abort();
        }
    }
}

/// Owns one source's listener configuration and its current activation.
pub struct SourceRuntime {
    pub descriptor: ComponentDescriptor,
    config: IngressConfig,
    live: Arc<Live<LiveSettings>>,
    mode: AdmissionMode,
    running: Option<Running>,
    adaptive: Option<AdaptiveBatchConfig>,
    discarded: Vec<OutputEnvelope>,
}

impl SourceRuntime {
    /// Takes the incarnation the host assigned the output at Start
    /// ([`drasi_plugin_sdk::StartContext::output_incarnation`]): volatile
    /// admission numbers its changes under it. Durable admission publishes
    /// under its journal's identity and ignores it.
    pub fn assign_incarnation(&mut self, incarnation: u64) -> Result<()> {
        if let AdmissionMode::Volatile {
            scope, identity, ..
        } = &mut self.mode
        {
            // The object keeps the incarnation of its first start.
            if identity.is_none() {
                *identity = Some(GraphProducerIdentity::volatile(
                    scope.0.clone(),
                    scope.1.clone(),
                    self.descriptor.id().clone(),
                    self.config.stream.clone(),
                    incarnation,
                )?);
            }
        }
        Ok(())
    }

    pub fn new(
        descriptor: ComponentDescriptor,
        config: IngressConfig,
        scope: Option<&Scope>,
        admission: Option<HostAdmission>,
    ) -> Result<Self> {
        config.validate()?;
        let mode = match admission {
            Some(service) => {
                anyhow::ensure!(
                    service.identity().stream() == &config.stream
                        && service.identity().component_id() == descriptor.id(),
                    "source identity or stream does not match its admission channel"
                );
                AdmissionMode::Durable(service)
            }
            None => AdmissionMode::Volatile {
                sequence: Arc::new(Mutex::new(0)),
                scope: (
                    scope
                        .map_or("plugin-standalone", |scope| scope.instance_id.as_str())
                        .to_owned(),
                    scope
                        .map_or("plugin-standalone", |scope| scope.graph_id.as_str())
                        .to_owned(),
                ),
                identity: None,
            },
        };
        Ok(Self {
            descriptor,
            live: Arc::new(Live::new(LiveSettings::from_config(&config))),
            config,
            mode,
            running: None,
            adaptive: None,
            discarded: Vec::new(),
        })
    }

    /// Enables bounded volatile prefetch with the shared adaptive settings,
    /// validated against this source's `ingressCapacity`.
    pub fn with_adaptive(mut self, config: Option<&AdaptiveBatchSettings>) -> Result<Self> {
        self.set_adaptive(config)?;
        Ok(self)
    }

    fn set_adaptive(&mut self, config: Option<&AdaptiveBatchSettings>) -> Result<()> {
        anyhow::ensure!(
            config.is_none() || matches!(self.mode, AdmissionMode::Volatile { .. }),
            "adaptive prefetch is a volatile ingress option; durable admission is scheduled by the host"
        );
        self.adaptive = adaptive_config(config, self.config.ingress_capacity)?;
        Ok(())
    }

    pub fn config(&self) -> &IngressConfig {
        &self.config
    }

    pub fn is_durable(&self) -> bool {
        matches!(self.mode, AdmissionMode::Durable(_))
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Takes the acknowledged but undelivered envelopes the last Stop
    /// discarded, oldest first, so a source can reconcile state that assumed
    /// they would be delivered. They are dropped at the next Start.
    pub fn take_discarded(&mut self) -> Vec<OutputEnvelope> {
        std::mem::take(&mut self.discarded)
    }

    /// The bound listener address while running; useful when `port` is zero.
    pub fn local_address(&self) -> Option<SocketAddr> {
        self.running.as_ref().map(|running| running.address)
    }

    /// Every bound listener address while running, in the order the ports
    /// were given to [`Self::start_listeners`].
    pub fn local_addresses(&self) -> Vec<SocketAddr> {
        self.running
            .as_ref()
            .map_or_else(Vec::new, |running| running.addresses.clone())
    }

    /// The live per-request settings shared with running handlers.
    pub fn live(&self) -> Arc<Live<LiveSettings>> {
        self.live.clone()
    }

    /// Replaces the listener configuration for the next Start. The stream and
    /// admission binding are fixed for the object's lifetime.
    pub fn reconfigure(
        &mut self,
        config: IngressConfig,
        adaptive: Option<&AdaptiveBatchSettings>,
    ) -> Result<()> {
        anyhow::ensure!(
            self.running.is_none(),
            "listener configuration changes require a stopped source"
        );
        anyhow::ensure!(
            config.stream == self.config.stream,
            "the source stream is fixed for the component's lifetime"
        );
        config.validate()?;
        let adaptive = adaptive_config(adaptive, config.ingress_capacity)?;
        anyhow::ensure!(
            adaptive.is_none() || matches!(self.mode, AdmissionMode::Volatile { .. }),
            "adaptive prefetch is a volatile ingress option"
        );
        self.live.store(LiveSettings::from_config(&config));
        self.config = config;
        self.adaptive = adaptive;
        Ok(())
    }

    /// Replaces the settings read per request; running handlers observe the
    /// new values on their next request.
    pub fn update_live(&mut self, config: IngressConfig) -> Result<()> {
        config.validate()?;
        self.live.store(LiveSettings::from_config(&config));
        self.config = config;
        Ok(())
    }

    /// Binds the listener and starts serving. Observes cancellation and the
    /// deadline while binding; nothing is left running on failure.
    pub async fn start<F, Work>(
        &mut self,
        cancellation: &LifecycleCancellation,
        deadline: Option<Instant>,
        serve: F,
    ) -> LifecycleResult
    where
        F: FnOnce(TcpListener, Arc<Ingress>) -> Work + Send,
        Work: Future<Output = Result<()>> + Send + 'static,
    {
        let port = self.config.port;
        self.start_listeners(
            cancellation,
            deadline,
            &[port],
            move |mut listeners, ingress| serve(listeners.remove(0), ingress),
        )
        .await
    }

    /// Binds one listener per port on the configured host, in order, and
    /// starts serving them as one activation sharing one [`Ingress`]. The
    /// first port is the primary [`Self::local_address`]. Every bind observes
    /// cancellation and the deadline; a failed bind closes the listeners
    /// already bound, so nothing is left running.
    pub async fn start_listeners<F, Work>(
        &mut self,
        cancellation: &LifecycleCancellation,
        deadline: Option<Instant>,
        ports: &[u16],
        serve: F,
    ) -> LifecycleResult
    where
        F: FnOnce(Vec<TcpListener>, Arc<Ingress>) -> Work + Send,
        Work: Future<Output = Result<()>> + Send + 'static,
    {
        if self.running.is_some() {
            return Err(anyhow::anyhow!("source is already started or still needs cleanup").into());
        }
        self.discarded.clear();
        if ports.is_empty() {
            return Err(anyhow::anyhow!("a source needs at least one listener").into());
        }
        let ip = self.config.ip()?;
        let mut listeners = Vec::with_capacity(ports.len());
        let mut addresses = Vec::with_capacity(ports.len());
        for port in ports {
            let address = SocketAddr::new(ip, *port);
            let listener = run_within(Some(cancellation), deadline, async {
                TcpListener::bind(address)
                    .await
                    .with_context(|| format!("bind source to {address}"))
            })
            .await?;
            let address = listener
                .local_addr()
                .context("read bound listener address")?;
            log::info!("listener started: address={address}");
            listeners.push(listener);
            addresses.push(address);
        }
        let address = addresses[0];
        let (sender, receiver) = match &self.mode {
            AdmissionMode::Volatile { .. } => {
                let (sender, receiver) = mpsc::channel(self.config.ingress_capacity);
                (Some(sender), Some(receiver))
            }
            AdmissionMode::Durable(_) => (None, None),
        };
        let shutdown = CancellationToken::new();
        let ingress = Arc::new(Ingress {
            config: self.config.clone(),
            source_id: self.descriptor.id().clone(),
            execution_scope: ExecutionScope::capture().with_context(ExecutionContext::default()),
            sender,
            shutdown: shutdown.clone(),
            abort: CancellationToken::new(),
            live: self.live.clone(),
            mode: self.mode.clone(),
            requests: Arc::new(Semaphore::new(self.config.ingress_capacity)),
            pause: RequestGate::new(),
            implicit: Mutex::new(None),
        });
        let stopped = shutdown.clone();
        let reported = Arc::new(AtomicBool::new(false));
        let report = reported.clone();
        let admission = ingress.durable().cloned();
        let work = serve(listeners, ingress.clone());
        let running = self.running.insert(Running {
            shutdown,
            ingress,
            receiver,
            listener: RwLock::new(None),
            reported,
            adaptive: self.adaptive.clone().map(|config| AdaptiveRead {
                monitor: ThroughputMonitor::new(config.throughput_window),
                config,
                pending: VecDeque::new(),
                deadline: None,
                target: 1,
            }),
            address,
            addresses,
        });
        spawn_owned_component_worker(&running.listener, async move {
            let _cancel = stopped.clone().drop_guard();
            let result = AssertUnwindSafe(work)
                .catch_unwind()
                .await
                .map_err(|panic| {
                    anyhow::anyhow!(
                        "listener panicked: {}",
                        panic
                            .downcast_ref::<String>()
                            .map(String::as_str)
                            .or_else(|| panic.downcast_ref::<&str>().copied())
                            .unwrap_or("non-string panic payload")
                    )
                })
                .and_then(|result| result);
            if !stopped.is_cancelled() {
                let mut reason = match &result {
                    Ok(()) => "listener ended unexpectedly".to_owned(),
                    Err(error) => format!("{error:#}"),
                };
                log::error!("listener failed: reason={reason}");
                if let Some(admission) = admission {
                    truncate(&mut reason, 4096);
                    if let Err(error) = admission.report_failure(&reason) {
                        log::error!("listener failure could not reach graph: {error}");
                    }
                }
                report.store(true, Ordering::Release);
            }
            result
        })
        .await
        .map_err(anyhow::Error::new)?;
        Ok(())
    }

    /// Completes a Pause: new admissions are refused and the call returns once
    /// in-flight admissions settle. Volatile events already queued remain
    /// queued for `next`. An incomplete Pause leaves the source admitting.
    pub async fn pause(
        &self,
        cancellation: &LifecycleCancellation,
        deadline: Option<Instant>,
    ) -> LifecycleResult {
        let running = self
            .running
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("source is not running"))?;
        // An incomplete Pause leaves the source admitting, as before.
        running
            .ingress
            .pause
            .pause(cancellation, deadline, || {})
            .await
    }

    pub fn resume(&self) -> LifecycleResult {
        let running = self
            .running
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("source is not running"))?;
        running.ingress.pause.resume();
        Ok(())
    }

    pub fn is_paused(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.ingress.is_paused())
    }

    pub async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        let running = self.running.as_mut().context("source has not started")?;
        let receiver = running
            .receiver
            .as_mut()
            .context("durable source is driven by graph admission, not next")?;
        tokio::select! {
            biased;
            _ = running.shutdown.cancelled() => {
                running.join(Duration::MAX, false).await.map_err(LifecycleError::into_source)?;
                anyhow::bail!("source listener closed");
            }
            envelope = receive_volatile(receiver, &mut running.adaptive) => match envelope {
                Some(envelope) => Ok(Some(envelope)),
                None => {
                    running.join(Duration::MAX, false).await.map_err(LifecycleError::into_source)?;
                    anyhow::bail!("ingress closed unexpectedly");
                }
            },
        }
    }

    /// Settles the activation.
    ///
    /// `Drain` stops accepting connections, requests and new admissions, and
    /// lets admissions already in flight finish: a durable commit completes
    /// and its client receives the real outcome (bounded by `timeoutMs`).
    /// `Abort` also interrupts in-flight admissions, which answer that their
    /// outcome is uncertain, and aborts the listener and its connections.
    /// The listener is joined within the deadline (or the configured timeout);
    /// on expiry ownership is retained, and a later Drain keeps waiting while
    /// a later Abort interrupts.
    pub async fn stop(&mut self, mode: StopMode, deadline: Option<Instant>) -> LifecycleResult {
        let Some(running) = &mut self.running else {
            return Ok(());
        };
        running.shutdown.cancel();
        running.ingress.pause.resume();
        if let Some(receiver) = &mut running.receiver {
            receiver.close();
        }
        if mode == StopMode::Abort {
            running.ingress.abort.cancel();
            if let Some(listener) = running.listener.get_mut() {
                listener.abort();
            }
        }
        let budget = deadline.map_or_else(
            || self.config.timeout() + Duration::from_secs(5),
            |deadline| deadline.saturating_duration_since(Instant::now()),
        );
        // Keep the handle on self until the join completes: a cancelled or
        // timed-out stop retains cleanup responsibility for the next attempt.
        running.join(budget, true).await?;
        let discarded_before = self.discarded.len();
        if let Some(batch) = running.adaptive.as_mut() {
            self.discarded.extend(batch.pending.drain(..));
        }
        if let Some(receiver) = &mut running.receiver {
            while let Ok(envelope) = receiver.try_recv() {
                self.discarded.push(envelope);
            }
        }
        let discarded = self.discarded.len() - discarded_before;
        if discarded > 0 {
            log::warn!(
                "volatile ingress stopped with acknowledged but unprocessed events: discarded={discarded}"
            );
        }
        self.running = None;
        Ok(())
    }
}

/// The shared adaptive validator with this source's ingress bound.
fn adaptive_config(
    settings: Option<&AdaptiveBatchSettings>,
    ingress_capacity: usize,
) -> Result<Option<AdaptiveBatchConfig>> {
    Ok(settings
        .map(|settings| settings.batch_config(BatchLimit::ingress(ingress_capacity)))
        .transpose()?)
}

fn truncate(reason: &mut String, limit: usize) {
    if reason.len() > limit {
        let mut end = limit - 3;
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason.truncate(end);
        reason.push_str("...");
    }
}

#[cfg(test)]
mod tests;
