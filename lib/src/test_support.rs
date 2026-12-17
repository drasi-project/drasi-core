// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Deterministic physical eligibility clocks for continuous models with
//! scheduled work: a Continuous Query, or any other continuous model whose
//! wakeups and physical time the Host owns (a stateful continuous model, such
//! as the Continuous Scheduler), whether a graph definition or
//! [`crate::DrasiLib::add_continuous_model`] declares it.
//!
//! Enable `drasi-lib/test-support` and attach a control by the continuous
//! model's name with
//! [`crate::DrasiLibBuilder::with_continuous_model_test_control_by_name`].
//! Drains use the continuous model's own scheduled work, transaction owner and
//! output handoff, without source events, a replacement runtime or changes to
//! logical time.
//!
//! [`lifecycle_contexts`] builds the hook contexts for tests that drive a
//! component directly. [`results`] holds the current results of a
//! producer in an application reaction, for tests that read them.

use drasi_contracts::sync::MutexExt as _;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex, Notify, OwnedMutexGuard};

use crate::{
    error::{DrasiError, OperationSubject, Result},
    graph::{
        ComponentGeneration, ComponentId, GraphError, GraphInspection, GraphInspector,
        PublicationObserver, QueryPublicationMode,
    },
};

pub mod lifecycle_contexts;
pub mod reconciliation;
pub mod results;

/// Builds an instance, then declares queries in it with
/// [`crate::DrasiLib::add_continuous_model`].
#[allow(async_fn_in_trait)]
pub trait BuildWithQueries {
    /// Builds the instance, then declares `queries` in order.
    ///
    /// # Errors
    ///
    /// When the instance does not build or a query is not declared.
    async fn build_with_queries(
        self,
        queries: impl IntoIterator<Item = crate::config::QueryConfig>,
    ) -> Result<crate::DrasiLib>;
}

impl BuildWithQueries for crate::DrasiLibBuilder {
    async fn build_with_queries(
        self,
        queries: impl IntoIterator<Item = crate::config::QueryConfig>,
    ) -> Result<crate::DrasiLib> {
        let core = self.build().await?;
        for query in queries {
            core.add_continuous_model(query).await?;
        }
        Ok(core)
    }
}

/// The actual output frontier of a controlled continuous model after its
/// currently eligible scheduled work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrainReport {
    /// Physical eligibility time in epoch milliseconds, not a source watermark.
    pub physical_time_ms: u64,
    /// Committed logical output sequence, not a replay transport sequence.
    ///
    /// Output produced or replayed by the drain has reached the immediate outgoing
    /// pipes and its delivery-confirmation hook has succeeded. This does not fence
    /// reactions, external effects or historical delivery.
    pub output_sequence: u64,
    /// The output epoch the output sequence belongs to: a Continuous Query's
    /// reset generation, or another continuous model's producer
    /// incarnation. It changes only when the output starts again.
    pub output_generation: u64,
    /// Whether this continuous model actually persists its output.
    pub output_persistent: bool,
    /// The continuous model's actual publication contract; controls never
    /// upgrade it.
    pub publication: QueryPublicationMode,
}

/// An independent continuous model clock and awaited due-work frontier.
///
/// Clones share time and request serialization. One control binds to one
/// continuous model by name; restarting that continuous model retains the
/// clock. Rebuilding a library requires a new control. Controls are not
/// persisted or part of configuration identities. A controlled continuous
/// model reads only this clock and is woken only by [`Self::advance_to`] and
/// [`Self::wake`].
#[derive(Clone)]
pub struct ContinuousModelTestControl {
    inner: Arc<ControlInner>,
}

struct ControlInner {
    now: AtomicU64,
    bound: AtomicBool,
    next_request: AtomicU64,
    operation: Arc<AsyncMutex<()>>,
    state: Mutex<ControlState>,
    queued: AtomicBool,
    changed: Notify,
}

#[derive(Default)]
struct ControlState {
    endpoint: Option<mpsc::Sender<u64>>,
    pending: HashMap<u64, PendingRequest>,
    failure: Option<Arc<GraphError>>,
}

impl ContinuousModelTestControl {
    /// Create an unbound clock. The builder validates the epoch-millisecond range.
    pub fn new(now_ms: u64) -> Self {
        Self {
            inner: Arc::new(ControlInner {
                now: AtomicU64::new(now_ms),
                bound: AtomicBool::new(false),
                next_request: AtomicU64::new(0),
                operation: Arc::new(AsyncMutex::new(())),
                state: Mutex::new(ControlState::default()),
                queued: AtomicBool::new(false),
                changed: Notify::new(),
            }),
        }
    }

    /// Current physical eligibility time, independent of logical event time.
    pub fn now(&self) -> u64 {
        self.inner.now.load(Ordering::Acquire)
    }

    /// Advance monotonically and drain the continuous model's actual currently
    /// due work: every output due at the new time, each delivered to the
    /// immediate outgoing pipes and confirmed before the next.
    ///
    /// Await readiness and establish that the continuous model has applied its
    /// input first. Source admission alone is not that boundary. A Continuous
    /// Query's logical evaluation still uses the scheduled due time, not this
    /// physical clock.
    ///
    /// Timeout includes serialization and output backpressure. Timeout or caller
    /// cancellation does not undo time/work or release graph-owned serialization.
    /// Lifecycle operations retain normal graceful cleanup: release deliberately
    /// blocked output/storage gates and await stop or shutdown. Controls do not
    /// force-cancel work or bypass cleanup.
    pub async fn advance_to(&self, now_ms: u64, timeout: Duration) -> Result<DrainReport> {
        self.request(Some(now_ms), timeout).await
    }

    /// Drain at unchanged time, acknowledging even an empty or not-yet-due queue.
    ///
    /// Stale scheduled entries use the evaluator's normal validation; a wake
    /// never substitutes for, or consumes, a newer not-yet-due generation.
    pub async fn wake(&self, timeout: Duration) -> Result<DrainReport> {
        self.request(None, timeout).await
    }

    async fn request(&self, now_ms: Option<u64>, timeout: Duration) -> Result<DrainReport> {
        tokio::time::timeout(timeout, async {
            let operation = self.inner.operation.clone().lock_owned().await;
            let endpoint = {
                let state = self.inner.state.lock_recover();
                state.endpoint.clone().ok_or_else(|| unavailable(&state))?
            };
            let permit = endpoint
                .clone()
                .reserve_owned()
                .await
                .map_err(|_| stopped())?;
            let rx = {
                let mut state = self.inner.state.lock_recover();
                if !state
                    .endpoint
                    .as_ref()
                    .is_some_and(|active| active.same_channel(&endpoint))
                {
                    return Err(unavailable(&state));
                }
                let now = now_ms.unwrap_or_else(|| self.now());
                if now < self.now() {
                    return Err(DrasiError::invalid_config(
                        "test physical clock cannot move backwards",
                    ));
                }
                validate_time(now)?;
                let id = self
                    .inner
                    .next_request
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |id| id.checked_add(1))
                    .map_err(|_| DrasiError::invalid_state("test request IDs exhausted"))?;
                let (tx, rx) = oneshot::channel();
                state.pending.insert(
                    id,
                    PendingRequest {
                        tx,
                        _operation: operation,
                    },
                );
                self.inner.now.store(now, Ordering::Release);
                permit.send(id);
                self.inner.queued.store(true, Ordering::Release);
                self.inner.changed.notify_one();
                rx
            };
            rx.await.map_err(|_| stopped())?
        })
        .await
        .map_err(|_| {
            DrasiError::operation_failed(
                "continuous model",
                OperationSubject::Control("continuous model test"),
                "drain",
                "timed out waiting for the continuous model's output frontier",
            )
        })?
    }

    pub(crate) fn bind(&self) -> Result<()> {
        validate_time(self.now())?;
        self.inner
            .bound
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| {
                DrasiError::invalid_config(
                    "a ContinuousModelTestControl can bind to only one continuous model",
                )
            })
    }

    /// The control's time as the physical clock a controlled continuous
    /// model reads.
    pub(crate) fn physical_clock(&self) -> Arc<dyn drasi_contracts::PhysicalClock> {
        Arc::new(ControlClock(self.inner.clone()))
    }

    pub(crate) fn observe_component(
        &self,
        inspector: &GraphInspector,
        id: ComponentId,
        generation: ComponentGeneration,
    ) -> Arc<dyn PublicationObserver> {
        let observer: Arc<dyn PublicationObserver> = Arc::new(FailureObserver {
            control: Arc::downgrade(&self.inner),
            component: (id, generation),
        });
        inspector.observe(&observer);
        observer
    }

    /// Fails requests with why the continuous model it names cannot take it,
    /// until that continuous model connects.
    pub(crate) fn refuse(&self, error: GraphError) {
        let mut state = self.inner.state.lock_recover();
        state.endpoint = None;
        state.failure = Some(Arc::new(error));
        for (_, request) in std::mem::take(&mut state.pending) {
            let _ = request.tx.send(Err(unavailable(&state)));
        }
    }

    pub(crate) fn connect(&self) -> Result<TestSession> {
        let mut state = self.inner.state.lock_recover();
        if state.endpoint.is_some() {
            return Err(DrasiError::invalid_state(
                "controlled continuous model is already started",
            ));
        }
        let (tx, rx) = mpsc::channel(1);
        state.endpoint = Some(tx);
        state.failure = None;
        self.inner.queued.store(false, Ordering::Release);
        Ok(TestSession {
            control: self.clone(),
            rx,
            active: None,
        })
    }

    pub(crate) async fn notified(&self) {
        loop {
            let notified = self.inner.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.inner.queued.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }
}

/// A control's time, read as a physical clock.
struct ControlClock(Arc<ControlInner>);

impl drasi_contracts::PhysicalClock for ControlClock {
    fn now(&self) -> anyhow::Result<u64> {
        Ok(self.0.now.load(Ordering::Acquire))
    }
}

fn validate_time(now: u64) -> Result<()> {
    if i64::try_from(now)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .is_none()
    {
        return Err(DrasiError::invalid_config(
            "test physical clock is out of range",
        ));
    }
    Ok(())
}

fn stopped() -> DrasiError {
    DrasiError::invalid_state(
        "controlled continuous model is not started or stopped before drain completion",
    )
}

fn unavailable(state: &ControlState) -> DrasiError {
    match &state.failure {
        Some(cause) => DrasiError::operation_failed(
            "continuous model",
            OperationSubject::Control("continuous model test"),
            "drain",
            format!("{cause:#}"),
        )
        .with_cause(GraphError::Reported {
            cause: cause.clone(),
        }),
        None => stopped(),
    }
}

struct PendingRequest {
    tx: oneshot::Sender<Result<DrainReport>>,
    _operation: OwnedMutexGuard<()>,
}

struct FailureObserver {
    control: Weak<ControlInner>,
    component: (ComponentId, ComponentGeneration),
}

impl PublicationObserver for FailureObserver {
    fn publish(&self, previous: &GraphInspection, current: &GraphInspection) {
        let Some(inner) = self.control.upgrade() else {
            return;
        };
        let (model, generation) = &self.component;
        if current
            .observed
            .components
            .get(model)
            .is_none_or(|node| node.generation != *generation)
        {
            return;
        }
        if let Some(failure) = current.observed.components.iter().find_map(|(id, node)| {
            if id != model
                && !current.desired.edges.iter().any(|edge| {
                    (&edge.definition.from.component == model
                        && &edge.definition.to.component == id)
                        || (&edge.definition.to.component == model
                            && &edge.definition.from.component == id)
                })
            {
                return None;
            }
            let failure = node.failure.as_ref()?;
            let unchanged = previous
                .observed
                .components
                .get(id)
                .and_then(|node| node.failure.as_ref())
                .is_some_and(|old| Arc::ptr_eq(&old.cause, &failure.cause));
            (!unchanged).then_some(failure)
        }) {
            let mut state = inner.state.lock_recover();
            state.failure.get_or_insert_with(|| failure.cause.clone());
            state.endpoint = None;
            for (_, request) in std::mem::take(&mut state.pending) {
                let _ = request.tx.send(Err(unavailable(&state)));
            }
        }
    }
}

pub(crate) struct TestSession {
    pub(crate) control: ContinuousModelTestControl,
    rx: mpsc::Receiver<u64>,
    active: Option<u64>,
}

impl TestSession {
    pub(crate) fn begin(&mut self) -> bool {
        if self.active.is_none() {
            // Serialize notification state with enqueue, even during a replay continuation.
            let _state = self.control.inner.state.lock_recover();
            if let Ok(id) = self.rx.try_recv() {
                self.control.inner.queued.store(false, Ordering::Release);
                self.active = Some(id);
            }
        }
        self.active.is_some()
    }

    pub(crate) fn complete(&mut self, report: DrainReport) {
        if let Some(id) = self.active.take() {
            let pending = self.control.inner.state.lock_recover().pending.remove(&id);
            if let Some(pending) = pending {
                let _ = pending.tx.send(Ok(report));
            }
        }
    }
}

impl Drop for TestSession {
    fn drop(&mut self) {
        let mut state = self.control.inner.state.lock_recover();
        state.endpoint = None;
        for (_, request) in std::mem::take(&mut state.pending) {
            let _ = request.tx.send(Err(unavailable(&state)));
        }
    }
}
