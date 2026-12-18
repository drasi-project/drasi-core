// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle contexts and authoring helpers.
//!
//! Every [`crate::PluginComponent`] implements six required hooks: Initialize,
//! Start, Pause, Resume, Stop and Dispose. Each receives a typed context with
//! the operation identity, deadline and cancellation token. The exporter
//! rejects invalid sequences before plugin code runs.

use std::{collections::BTreeMap, future::Future};

pub use drasi_contracts::component::lifecycle::{
    nothing_to_do, run_within, unsupported, ApplyError, Assessment, CancellationToken,
    DisposeReason, Interrupted, LifecycleError, LifecycleResult, OperationScope, StateIntent,
    StopMode, UpdateBoundary,
};
pub use drasi_contracts::runtime::pause::{PauseControl, PauseGate, PauseState};
use drasi_contracts::runtime::workers::spawn_component_worker;
/// The failure taxonomy a [`LifecycleError`] carries.
pub use drasi_contracts::FailureKind;
use futures::stream::{FuturesUnordered, StreamExt as _};
use tokio::task::JoinHandle;

use crate::Credentials;
use drasi_contracts::PortId;

macro_rules! scoped_context {
    ($name:ident) => {
        impl $name {
            /// Returns the operation's identity, deadline and cancellation.
            pub fn scope(&self) -> &OperationScope {
                &self.scope
            }

            /// Returns the token signalled before the host stops waiting for or drops this hook.
            pub fn cancellation(&self) -> &CancellationToken {
                self.scope.cancellation()
            }

            /// Returns when the host stops waiting. Expiry is neither completion nor rollback.
            pub fn deadline(&self) -> Option<tokio::time::Instant> {
                self.scope.deadline()
            }
        }
    };
}

/// Context for [`crate::PluginComponent::initialize`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct InitializeContext {
    scope: OperationScope,
}

/// Context for [`crate::PluginComponent::start`].
#[non_exhaustive]
pub struct StartContext {
    scope: OperationScope,
    credentials: Option<Credentials>,
    fresh_start: Option<bool>,
    unconnected_inputs: bool,
    state_subscribers: bool,
    output_sequence_floors: BTreeMap<PortId, u64>,
    output_incarnations: BTreeMap<PortId, u64>,
}

/// Context for [`crate::PluginComponent::pause`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PauseContext {
    scope: OperationScope,
}

/// Context for [`crate::PluginComponent::resume`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ResumeContext {
    scope: OperationScope,
}

/// Context for [`crate::PluginComponent::stop`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct StopContext {
    scope: OperationScope,
    mode: StopMode,
}

/// Context for [`crate::PluginComponent::dispose`].
#[derive(Clone)]
#[non_exhaustive]
pub struct DisposeContext {
    scope: OperationScope,
    reason: DisposeReason,
    intent: StateIntent,
    attempt: u32,
    credentials: Option<Credentials>,
}

/// Context for [`crate::PluginManagement::apply`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ApplyContext {
    scope: OperationScope,
    boundary: UpdateBoundary,
}

scoped_context!(InitializeContext);
scoped_context!(StartContext);
scoped_context!(PauseContext);
scoped_context!(ResumeContext);
scoped_context!(StopContext);
scoped_context!(DisposeContext);
scoped_context!(ApplyContext);

impl InitializeContext {
    /// Creates an Initialize context.
    pub fn new(scope: OperationScope) -> Self {
        Self { scope }
    }
}

impl StartContext {
    /// Creates a Start context with the activation's credentials, if any.
    pub fn new(scope: OperationScope, credentials: Option<Credentials>) -> Self {
        Self {
            scope,
            credentials,
            fresh_start: None,
            unconnected_inputs: false,
            state_subscribers: false,
            output_sequence_floors: BTreeMap::new(),
            output_incarnations: BTreeMap::new(),
        }
    }

    /// Reports whether this is a source's very first start.
    pub fn with_fresh_start(mut self, fresh_start: Option<bool>) -> Self {
        self.fresh_start = fresh_start;
        self
    }

    /// Returns, for a source, `Some(true)` on its very first start, when no subscriber
    /// has a saved live position or a completed configured bootstrap. The host then holds
    /// live delivery until the first bootstrap boundary; later subscribers
    /// bootstrap while live changes continue. `None` when the host does not know.
    pub fn fresh_start(&self) -> Option<bool> {
        self.fresh_start
    }

    pub(crate) fn with_unconnected_inputs(mut self, unconnected: bool) -> Self {
        self.unconnected_inputs = unconnected;
        self
    }

    /// Returns whether the Host verified that this subscriber has no configured
    /// input or seed.
    /// No producer has been read and no producer position may be advanced.
    pub fn unconnected_inputs(&self) -> bool {
        self.unconnected_inputs
    }

    pub(crate) fn with_state_subscribers(mut self, subscribed: bool) -> Self {
        self.state_subscribers = subscribed;
        self
    }

    /// Returns whether a downstream component has installed this output's
    /// current view. A
    /// component that replaces that view must publish the change, not a new epoch.
    pub fn state_subscribers(&self) -> bool {
        self.state_subscribers
    }

    /// Reports the last sequence each output port has carried.
    pub fn with_output_sequence_floors(mut self, floors: BTreeMap<PortId, u64>) -> Self {
        self.output_sequence_floors = floors;
        self
    }

    /// Returns the last sequence each output port has carried while the host ran.
    /// Outputs on a port must stay above its floor, so a producer that starts
    /// a new epoch, or replaces an earlier one, continues the numbering.
    pub fn output_sequence_floors(&self) -> &BTreeMap<PortId, u64> {
        &self.output_sequence_floors
    }

    /// Reports the incarnation the host assigned each output port.
    pub fn with_output_incarnations(mut self, incarnations: BTreeMap<PortId, u64>) -> Self {
        self.output_incarnations = incarnations;
        self
    }

    /// Returns the incarnation the host's graph assigned each output port:
    /// a producer without a kept identity for a port begins its numbering
    /// with it (`GraphProducerIdentity`'s incarnation). Plugins never choose
    /// an incarnation; the same object gets the same one at every start.
    pub fn output_incarnations(&self) -> &BTreeMap<PortId, u64> {
        &self.output_incarnations
    }

    /// The incarnation the host assigned output `port`.
    ///
    /// # Errors
    ///
    /// Returns an error when the host assigned the port none.
    pub fn output_incarnation(&self, port: &PortId) -> anyhow::Result<u64> {
        self.output_incarnations
            .get(port)
            .copied()
            .ok_or_else(|| anyhow::anyhow!("the host assigned output '{port}' no incarnation"))
    }

    /// Returns the resolved activation credentials, present only when the factory declares
    /// activation credentials. Never persist them or copy them into configuration.
    pub fn credentials(&self) -> Option<&Credentials> {
        self.credentials.as_ref()
    }

    /// Takes ownership of the credentials, leaving none in the context.
    pub fn take_credentials(&mut self) -> Option<Credentials> {
        self.credentials.take()
    }

    /// Returns a fresh scope for this activation's workers.
    pub fn activation_scope(&self) -> ActivationScope {
        ActivationScope::new()
    }
}

impl std::fmt::Debug for StartContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartContext")
            .field("scope", &self.scope)
            .field(
                "credentials",
                &self.credentials.as_ref().map(|_| "<redacted>"),
            )
            .field("fresh_start", &self.fresh_start)
            .field("output_sequence_floors", &self.output_sequence_floors)
            .field("output_incarnations", &self.output_incarnations)
            .finish()
    }
}

impl PauseContext {
    /// Creates a Pause context.
    pub fn new(scope: OperationScope) -> Self {
        Self { scope }
    }
}

impl ResumeContext {
    /// Creates a Resume context.
    pub fn new(scope: OperationScope) -> Self {
        Self { scope }
    }
}

impl StopContext {
    /// Creates a Stop context in `mode`.
    pub fn new(scope: OperationScope, mode: StopMode) -> Self {
        Self { scope, mode }
    }

    /// `Drain` completes in-flight work; `Abort` cancels promptly.
    pub fn mode(&self) -> StopMode {
        self.mode
    }
}

impl DisposeContext {
    /// Fails when the reason forbids the intent.
    pub fn new(
        scope: OperationScope,
        reason: DisposeReason,
        intent: StateIntent,
        attempt: u32,
    ) -> LifecycleResult<Self> {
        reason.validate(intent)?;
        Ok(Self {
            scope,
            reason,
            intent,
            attempt,
            credentials: None,
        })
    }

    /// Attaches freshly resolved activation credentials for an `Erase` dispose.
    pub fn with_credentials(mut self, credentials: Option<Credentials>) -> Self {
        self.credentials = credentials;
        self
    }

    /// Returns the activation credentials, resolved anew for this dispose: present only
    /// for an `Erase` dispose of a component whose factory declares
    /// activation credentials. Erasure may need to reach an external system
    /// even when the component never started in this process, so the host
    /// supplies the same credentials a start would receive. Never persist
    /// them or copy them into configuration.
    pub fn credentials(&self) -> Option<&Credentials> {
        self.credentials.as_ref()
    }

    /// Takes ownership of the credentials, leaving none in the context.
    pub fn take_credentials(&mut self) -> Option<Credentials> {
        self.credentials.take()
    }

    /// Returns why the component is being disposed of.
    pub fn reason(&self) -> DisposeReason {
        self.reason
    }

    /// `Erase` permits erasing only state this component owns, using the
    /// processing and state services it was constructed with. The host keeps
    /// those services open for the duration of an `Erase` Dispose.
    pub fn intent(&self) -> StateIntent {
        self.intent
    }

    /// Returns whether the intent is `Erase`.
    pub fn erases_owned_state(&self) -> bool {
        self.intent == StateIntent::Erase
    }

    /// One for the first attempt; retries keep the same reason and intent.
    pub fn attempt(&self) -> u32 {
        self.attempt
    }
}

impl std::fmt::Debug for DisposeContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DisposeContext")
            .field("scope", &self.scope)
            .field("reason", &self.reason)
            .field("intent", &self.intent)
            .field("attempt", &self.attempt)
            .field(
                "credentials",
                &self.credentials.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl ApplyContext {
    /// Creates an Apply context at `boundary`.
    pub fn new(scope: OperationScope, boundary: UpdateBoundary) -> Self {
        Self { scope, boundary }
    }

    /// Returns the boundary that the host established before calling `apply`.
    pub fn boundary(&self) -> UpdateBoundary {
        self.boundary
    }
}

/// How one activation worker ended.
enum WorkerEnd {
    /// The worker finished.
    Finished,
    /// The worker failed before Stop began; the failure was reported then.
    Reported,
}

/// Owns one activation's workers.
///
/// Each worker that reads, writes or emits on its own takes a [`PauseGate`]
/// and calls [`PauseGate::wait_running`] at boundaries where it holds no open
/// work. [`ActivationScope::pause`] returns once every gate has acknowledged,
/// so nothing is emitted while paused. [`ActivationScope::stop`] cancels the
/// token, closes the gates and joins the workers within the hook's deadline.
///
/// A worker failure is reported once, when it happens: a worker that returns
/// an error before Stop begins, or panics, fails the component's activation
/// with a retryable processing failure, and Stop does not report it again.
pub struct ActivationScope {
    token: CancellationToken,
    pause: PauseControl,
    workers: FuturesUnordered<JoinHandle<anyhow::Result<WorkerEnd>>>,
    first_error: Option<anyhow::Error>,
    /// Whether the workers were registered while a Host-facing instance
    /// observed them, so their panics were reported when they happened.
    observed: bool,
}

impl Default for ActivationScope {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ActivationScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActivationScope")
            .field("pause", &self.pause.state())
            .field("workers", &self.workers.len())
            .finish_non_exhaustive()
    }
}

impl Drop for ActivationScope {
    fn drop(&mut self) {
        for worker in self.workers.iter() {
            worker.abort();
        }
    }
}

impl ActivationScope {
    /// Creates an activation scope with no workers.
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
            pause: PauseControl::new(),
            workers: FuturesUnordered::new(),
            first_error: None,
            observed: false,
        }
    }

    /// Returns the token cancelled when the activation stops.
    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    /// Returns a gate for one worker. Every worker that produces output on its own
    /// must take one; a Pause waits for all of them.
    pub fn gate(&self) -> PauseGate {
        self.pause.gate()
    }

    /// Spawns a worker on the current runtime, as
    /// [`drasi_contracts::runtime::workers::spawn_component_worker`] does: it
    /// keeps the component's telemetry scope, so its logs are attributed to the
    /// component, and a panic is reported when it happens.
    ///
    /// Call it from the hook that starts the worker, usually `start`. An error
    /// the worker returns before Stop begins is reported then, as a retryable
    /// failure of the activation (without a Host, it is logged); Stop does not
    /// report it again. An error it returns after Stop began is a failure of
    /// Stop.
    pub fn spawn<F>(&mut self, worker: F)
    where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let stopping = self.token.clone();
        let instance = crate::transport::observed_instance();
        self.observed = instance.is_some();
        self.workers.push(spawn_component_worker(async move {
            match worker.await {
                Ok(()) => Ok(WorkerEnd::Finished),
                Err(error) if stopping.is_cancelled() => Err(error),
                Err(error) => {
                    let reason = format!("activation worker failed: {error:#}");
                    match instance.as_ref().and_then(std::sync::Weak::upgrade) {
                        Some(instance) => instance.worker_failed(&reason),
                        None => log::error!("{reason}"),
                    }
                    Ok(WorkerEnd::Reported)
                }
            }
        }));
    }

    /// Requests Pause and waits until every gate acknowledges. On expiry
    /// (`Retryable`) or cancellation the request is withdrawn and the
    /// workers keep running.
    pub async fn pause(&self, context: &PauseContext) -> LifecycleResult {
        self.pause
            .pause(context.deadline(), context.cancellation())
            .await
    }

    /// Ends a Pause, letting the gated workers continue.
    pub fn resume(&self) {
        self.pause.resume();
    }

    /// Returns whether every gate has acknowledged the current Pause.
    pub fn is_paused(&self) -> bool {
        self.pause.is_paused()
    }

    /// Returns the number of workers not yet joined.
    pub fn workers(&self) -> usize {
        self.workers.len()
    }

    /// Cancels the token, closes the gates and joins every worker; `Abort`
    /// also aborts them. If the deadline passes or the host cancels first,
    /// the remaining workers are kept and the error is retryable, so a
    /// retried Stop joins them.
    ///
    /// A failure reported when it happened (an error returned before Stop
    /// began, or a panic) is logged at debug and does not fail Stop. A worker
    /// that returns an error while it stops makes Stop fail terminally once
    /// all have been joined; an aborted worker is not an error.
    pub async fn stop(&mut self, context: &StopContext) -> LifecycleResult {
        self.token.cancel();
        self.pause.close();
        if context.mode() == StopMode::Abort {
            for worker in self.workers.iter() {
                worker.abort();
            }
        }
        loop {
            let joined = context
                .scope()
                .run(async { Ok::<_, LifecycleError>(self.workers.next().await) })
                .await
                .map_err(|error| match error.kind() {
                    FailureKind::Transient => {
                        let running = self.workers.len();
                        LifecycleError::retryable(error.into_source().context(format!(
                            "{running} activation worker(s) still running at the stop deadline"
                        )))
                    }
                    _ => error,
                })?;
            let Some(result) = joined else { break };
            match result {
                Ok(Ok(WorkerEnd::Finished)) => {}
                Ok(Ok(WorkerEnd::Reported)) => {
                    log::debug!("an activation worker had already failed");
                }
                Ok(Err(error)) => {
                    self.first_error
                        .get_or_insert(error.context("activation worker failed while stopping"));
                }
                Err(join) if join.is_cancelled() => {}
                Err(join) if self.observed => {
                    log::debug!("an activation worker had already panicked: {join}");
                }
                Err(join) => log::error!("an activation worker panicked: {join}"),
            }
        }
        match self.first_error.take() {
            Some(error) => Err(LifecycleError::terminal(error)),
            None => Ok(()),
        }
    }
}

/// Implements every lifecycle hook as [`nothing_to_do`].
///
/// An explicit opt-in for components that own no instance or activation work.
/// Pause succeeds immediately, so a component using this macro must not run
/// independent workers that produce output while paused.
///
/// A component with some hooks of its own lists the passive ones by name:
/// `passive_lifecycle!(initialize, pause, resume, dispose)`.
///
/// Use it inside an `#[async_trait]` impl; it emits the boxed signatures that
/// `async_trait` produces, because attribute macros run before it expands.
#[macro_export]
macro_rules! passive_lifecycle {
    () => {
        $crate::passive_lifecycle!(initialize, start, pause, resume, stop, dispose);
    };
    (@hook $hook:ident, $($context:tt)+) => {
        fn $hook<'this, 'ctx, 'async_trait>(
            &'this mut self,
            _: &'ctx $($context)+,
        ) -> ::std::pin::Pin<
            ::std::boxed::Box<
                dyn ::std::future::Future<Output = $crate::lifecycle::LifecycleResult>
                    + ::std::marker::Send
                    + 'async_trait,
            >,
        >
        where
            'this: 'async_trait,
            'ctx: 'async_trait,
            Self: 'async_trait,
        {
            ::std::boxed::Box::pin(async { $crate::lifecycle::nothing_to_do() })
        }
    };
    (@one initialize) => {
        $crate::passive_lifecycle!(@hook initialize, $crate::lifecycle::InitializeContext);
    };
    (@one start) => {
        $crate::passive_lifecycle!(@hook start, mut $crate::lifecycle::StartContext);
    };
    (@one pause) => {
        $crate::passive_lifecycle!(@hook pause, $crate::lifecycle::PauseContext);
    };
    (@one resume) => {
        $crate::passive_lifecycle!(@hook resume, $crate::lifecycle::ResumeContext);
    };
    (@one stop) => {
        $crate::passive_lifecycle!(@hook stop, $crate::lifecycle::StopContext);
    };
    (@one dispose) => {
        $crate::passive_lifecycle!(@hook dispose, $crate::lifecycle::DisposeContext);
    };
    ($($hook:ident),+ $(,)?) => {
        $($crate::passive_lifecycle!(@one $hook);)+
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct Passive(drasi_contracts::ComponentDescriptor);

    #[async_trait::async_trait]
    impl crate::PluginComponent for Passive {
        fn descriptor(&self) -> &drasi_contracts::ComponentDescriptor {
            &self.0
        }
        fn configuration(&self) -> anyhow::Result<serde_json::Value> {
            Ok(serde_json::json!({}))
        }
        crate::passive_lifecycle!();
    }

    #[allow(dead_code)]
    fn passive_lifecycle_implements_the_trait(
        component: Passive,
    ) -> Box<dyn crate::PluginComponent> {
        Box::new(component)
    }

    fn scope(deadline: Option<Duration>) -> OperationScope {
        OperationScope::new(
            "op",
            "c",
            1,
            deadline.map(|d| tokio::time::Instant::now() + d),
            CancellationToken::new(),
        )
    }

    #[tokio::test]
    async fn activation_scope_pauses_at_worker_boundaries_and_drains() -> anyhow::Result<()> {
        let mut activation = ActivationScope::new();
        let token = activation.token();
        let mut gate = activation.gate();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let (step_tx, mut step) = tokio::sync::mpsc::unbounded_channel::<()>();
        activation.spawn(async move {
            while gate.wait_running().await {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = gate.pause_requested() => continue,
                    Some(()) = step.recv() => { let _ = tx.send(()); }
                }
            }
            Ok(())
        });
        step_tx.send(())?;
        rx.recv().await;
        activation.pause(&PauseContext::new(scope(None))).await?;
        assert!(activation.is_paused());
        step_tx.send(())?;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(rx.try_recv().is_err(), "emitted while paused");
        activation.resume();
        rx.recv().await;
        activation
            .stop(&StopContext::new(scope(None), StopMode::Drain))
            .await?;

        let mut aborted = ActivationScope::new();
        aborted.spawn(std::future::pending());
        aborted
            .stop(&StopContext::new(scope(None), StopMode::Abort))
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn pause_times_out_when_a_worker_never_reaches_a_boundary() {
        let activation = ActivationScope::new();
        let _gate = activation.gate();
        let error = activation
            .pause(&PauseContext::new(scope(Some(Duration::from_millis(10)))))
            .await
            .unwrap_err();
        assert!(error.is_retryable());
        assert!(!activation.is_paused());
    }

    #[tokio::test]
    async fn stop_times_out_then_a_retry_joins_the_leftover_workers() -> anyhow::Result<()> {
        let mut activation = ActivationScope::new();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        activation.spawn(async move {
            let _ = released.await;
            anyhow::bail!("worker failed while draining")
        });
        let timeout = StopContext::new(scope(Some(Duration::from_millis(10))), StopMode::Drain);
        let error = activation.stop(&timeout).await.unwrap_err();
        assert!(error.is_retryable());
        assert_eq!(activation.workers(), 1);

        let _ = release.send(());
        let error = activation
            .stop(&StopContext::new(scope(None), StopMode::Drain))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), FailureKind::Permanent);
        assert_eq!(activation.workers(), 0);
        activation
            .stop(&StopContext::new(scope(None), StopMode::Drain))
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_failure_before_stop_is_reported_when_it_happens_and_stop_succeeds(
    ) -> anyhow::Result<()> {
        let instance = std::sync::Arc::new(crate::transport::PanicState::default());
        let mut activation = ActivationScope::new();
        {
            let _observed = instance.observe_workers();
            activation.spawn(async { anyhow::bail!("lost the connection") });
            activation.spawn(async { panic!("worker bug") });
            let token = activation.token();
            activation.spawn(async move {
                token.cancelled().await;
                Ok(())
            });
        }
        let reported =
            tokio::time::timeout(Duration::from_secs(5), instance.wait_worker_failure()).await?;
        assert!(
            reported.contains("lost the connection") || reported.contains("worker bug"),
            "{reported}"
        );
        activation
            .stop(&StopContext::new(scope(None), StopMode::Drain))
            .await?;
        assert_eq!(activation.workers(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_worker_panic_reaches_the_observer_when_it_happens() -> anyhow::Result<()> {
        let (panicked, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let mut activation = ActivationScope::new();
        {
            let _observer = drasi_contracts::runtime::workers::observe_worker_panics(
                std::sync::Arc::new(move |message: &str| {
                    let _ = panicked.send(message.to_owned());
                }),
            );
            activation.spawn(async { panic!("worker bug") });
        }
        let message = tokio::time::timeout(Duration::from_secs(5), observed.recv()).await?;
        assert_eq!(message.as_deref(), Some("worker bug"));
        activation
            .stop(&StopContext::new(scope(None), StopMode::Drain))
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn an_unobserved_failure_before_stop_does_not_fail_stop() -> anyhow::Result<()> {
        let mut activation = ActivationScope::new();
        activation.spawn(async { anyhow::bail!("lost the connection") });
        while !activation.workers.iter().all(JoinHandle::is_finished) {
            tokio::task::yield_now().await;
        }
        activation
            .stop(&StopContext::new(scope(None), StopMode::Drain))
            .await?;
        Ok(())
    }

    #[test]
    fn dispose_context_rejects_forbidden_intent() {
        let scope = OperationScope::new("op", "c", 1, None, CancellationToken::new());
        assert!(DisposeContext::new(
            scope.clone(),
            DisposeReason::Shutdown,
            StateIntent::Erase,
            1
        )
        .is_err());
        assert!(DisposeContext::new(scope, DisposeReason::Removal, StateIntent::Erase, 1).is_ok());
    }
}
