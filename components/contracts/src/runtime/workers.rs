// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Cancellation-safe joining of workers retained by their component owner.

use std::{
    cell::RefCell,
    future::Future,
    panic::{catch_unwind, resume_unwind, AssertUnwindSafe},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

mod snapshot;
mod stop;
pub use snapshot::{SnapshotRun, SnapshotWorker};
pub use stop::{Shutdown, StopRequest, StopSignal};

/// Receives the bounded message of a panic in an owned worker.
///
/// The owner of the work that registers a worker (for a plugin, the SDK
/// instance whose operation is being polled) installs it with
/// [`observe_worker_panics`]. It runs on the panicking worker's thread after
/// the unwind was caught and must not block.
pub type WorkerPanicObserver = Arc<dyn Fn(&str) + Send + Sync>;

thread_local! {
    static OBSERVER: RefCell<Option<WorkerPanicObserver>> = const { RefCell::new(None) };
}

/// Restores the previously installed observer when dropped.
#[must_use = "the observer is installed only while the scope is alive"]
pub struct WorkerPanicScope {
    previous: Option<WorkerPanicObserver>,
}

impl Drop for WorkerPanicScope {
    fn drop(&mut self) {
        let previous = self.previous.take();
        let _ = OBSERVER.try_with(|current| *current.borrow_mut() = previous);
    }
}

/// Installs `observer` on this thread while the returned scope is alive.
///
/// Every worker registered through this module while the scope is active
/// captures the observer, and so does every worker those workers register in
/// turn. When such a worker panics, the observer receives the panic message
/// before the unwind continues, so joining the worker still reports
/// [`WorkerCleanupError::Join`] with a panic. Without an observer a worker
/// panic is seen only when the worker is joined.
pub fn observe_worker_panics(observer: WorkerPanicObserver) -> WorkerPanicScope {
    WorkerPanicScope {
        previous: OBSERVER
            .try_with(|current| current.borrow_mut().replace(observer))
            .ok()
            .flatten(),
    }
}

fn current_observer() -> Option<WorkerPanicObserver> {
    OBSERVER
        .try_with(|current| current.borrow().clone())
        .ok()
        .flatten()
}

fn enter(observer: &Option<WorkerPanicObserver>) -> Option<WorkerPanicScope> {
    observer.clone().map(observe_worker_panics)
}

/// Returns a bounded, owned description of a panic payload.
pub fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("non-string panic payload");
    let mut end = message.len().min(2048);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message[..end].to_owned()
}

fn report(observer: &Option<WorkerPanicObserver>, payload: Box<dyn std::any::Any + Send>) -> ! {
    if let Some(observer) = observer {
        let message = panic_message(payload.as_ref());
        // A failing observer must not replace the original panic.
        let _ = catch_unwind(AssertUnwindSafe(|| observer(&message)));
    }
    resume_unwind(payload)
}

/// Reports a panic of the wrapped worker to the observer captured at registration.
struct Observed<F> {
    future: Pin<Box<F>>,
    observer: Option<WorkerPanicObserver>,
}

impl<F: Future> Future for Observed<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let _scope = enter(&this.observer);
        match catch_unwind(AssertUnwindSafe(|| this.future.as_mut().poll(context))) {
            Ok(poll) => poll,
            Err(payload) => report(&this.observer, payload),
        }
    }
}

fn observed<F: Future>(future: F) -> Observed<F> {
    Observed {
        future: Box::pin(future),
        observer: current_observer(),
    }
}

fn observed_blocking<F, T>(work: F) -> impl FnOnce() -> T
where
    F: FnOnce() -> T,
{
    let observer = current_observer();
    move || {
        let _scope = enter(&observer);
        match catch_unwind(AssertUnwindSafe(work)) {
            Ok(value) => value,
            Err(payload) => report(&observer, payload),
        }
    }
}

/// A worker slot is already occupied; the previous worker must be joined first.
#[derive(Debug, thiserror::Error)]
#[error("the previous worker must be joined before another worker can be started")]
pub struct WorkerAlreadyOwned;

/// Acquires ownership before spawning; even a finished worker must be joined first.
///
/// The worker keeps no execution scope. Components register their workers
/// with [`spawn_owned_component_worker`] or [`spawn_owned_scoped_worker`],
/// which keep the component binding so that worker logs stay attributed.
pub(crate) async fn spawn_owned_worker<F>(
    slot: &RwLock<Option<JoinHandle<F::Output>>>,
    future: F,
) -> Result<(), WorkerAlreadyOwned>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let future = observed(future);
    register_owned_worker(slot, || tokio::spawn(future)).await
}

/// Returns a long-lived component worker retains its binding, never its start parent.
///
/// A panic reaches the observer installed with [`observe_worker_panics`]
/// when it happens. The caller owns the returned handle and joins it.
pub fn spawn_component_worker<F>(future: F) -> JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    spawn_in_component_scope(observed(future))
}

fn spawn_in_component_scope<F>(future: F) -> JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let scope = crate::telemetry::ExecutionScope::capture()
        .with_context(crate::telemetry::ExecutionContext::default());
    tokio::spawn(scope.scope(future))
}

/// Registers a component's long-lived worker in a slot the component owns
/// directly (a plain field reached through `&mut self`), after checking that
/// the previous worker was joined.
///
/// The worker is spawned as by [`spawn_component_worker`]. Join it with
/// [`join_owned_worker`], [`join_owned_worker_gracefully`] or
/// [`cancel_owned_worker`].
pub fn own_component_worker<F>(
    slot: &mut Option<JoinHandle<F::Output>>,
    future: F,
) -> Result<(), WorkerAlreadyOwned>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    if slot.is_some() {
        return Err(WorkerAlreadyOwned);
    }
    *slot = Some(spawn_component_worker(future));
    Ok(())
}

/// [`own_component_worker`] for long-lived blocking work: keeps the
/// component binding but not the initiating trace context.
pub fn own_component_blocking_worker<F, T>(
    slot: &mut Option<JoinHandle<T>>,
    work: F,
) -> Result<(), WorkerAlreadyOwned>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    if slot.is_some() {
        return Err(WorkerAlreadyOwned);
    }
    let scope = crate::telemetry::ExecutionScope::capture()
        .with_context(crate::telemetry::ExecutionContext::default());
    let work = observed_blocking(move || scope.in_scope(work));
    *slot = Some(tokio::task::spawn_blocking(work));
    Ok(())
}

/// Spawns short-lived work, such as one query, that preserves the initiating
/// context. A panic reaches the observer installed with
/// [`observe_worker_panics`]. The caller owns the returned handle and joins
/// it.
pub fn spawn_scoped_worker<F>(future: F) -> JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(crate::telemetry::ExecutionScope::capture().scope(observed(future)))
}

/// Registers a component's long-lived worker after acquiring ownership.
///
/// The worker keeps the component binding (not its start parent), so its
/// logs stay attributed to the component, and a panic reaches the observer
/// installed with [`observe_worker_panics`] when it happens.
pub async fn spawn_owned_component_worker<F>(
    slot: &RwLock<Option<JoinHandle<F::Output>>>,
    future: F,
) -> Result<(), WorkerAlreadyOwned>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let future = observed(future);
    register_owned_worker(slot, || spawn_in_component_scope(future)).await
}

/// Spawns short-lived work, such as one snapshot, that preserves the
/// initiating context.
pub async fn spawn_owned_scoped_worker<F>(
    slot: &RwLock<Option<JoinHandle<F::Output>>>,
    future: F,
) -> Result<(), WorkerAlreadyOwned>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let scope = crate::telemetry::ExecutionScope::capture();
    spawn_owned_worker(slot, scope.scope(future)).await
}

/// Registers blocking work after acquiring ownership, keeping the current
/// execution scope and context.
///
/// # Errors
///
/// Returns [`WorkerAlreadyOwned`] when the slot is occupied.
pub async fn spawn_owned_scoped_blocking_worker<F, T>(
    slot: &RwLock<Option<JoinHandle<T>>>,
    work: F,
) -> Result<(), WorkerAlreadyOwned>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let scope = crate::telemetry::ExecutionScope::capture();
    spawn_owned_blocking_worker(slot, move || scope.in_scope(work)).await
}

/// Registers long-lived blocking work after acquiring ownership, keeping the
/// component binding but not the initiating trace context.
///
/// # Errors
///
/// Returns [`WorkerAlreadyOwned`] when the slot is occupied.
pub async fn spawn_owned_component_blocking_worker<F, T>(
    slot: &RwLock<Option<JoinHandle<T>>>,
    work: F,
) -> Result<(), WorkerAlreadyOwned>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let scope = crate::telemetry::ExecutionScope::capture()
        .with_context(crate::telemetry::ExecutionContext::default());
    spawn_owned_blocking_worker(slot, move || scope.in_scope(work)).await
}

/// Registers in an already available ownership slot without suspending.
///
/// Intended for an owner's short registration/commit section. A busy slot is
/// rejected before work is submitted, just like an occupied one.
pub fn try_spawn_owned_worker<F>(
    slot: &RwLock<Option<JoinHandle<F::Output>>>,
    future: F,
) -> Result<(), WorkerAlreadyOwned>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let mut slot = slot.try_write().map_err(|_| WorkerAlreadyOwned)?;
    if slot.is_some() {
        return Err(WorkerAlreadyOwned);
    }
    *slot = Some(tokio::spawn(observed(future)));
    Ok(())
}

/// Acquires ownership before submitting blocking work to the runtime.
pub async fn spawn_owned_blocking_worker<F, T>(
    slot: &RwLock<Option<JoinHandle<T>>>,
    work: F,
) -> Result<(), WorkerAlreadyOwned>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let work = observed_blocking(work);
    register_owned_worker(slot, || tokio::task::spawn_blocking(work)).await
}

async fn register_owned_worker<T: Send + 'static>(
    slot: &RwLock<Option<JoinHandle<T>>>,
    spawn: impl FnOnce() -> JoinHandle<T> + Send,
) -> Result<(), WorkerAlreadyOwned> {
    let mut slot = slot.write().await;
    if slot.is_some() {
        return Err(WorkerAlreadyOwned);
    }
    *slot = Some(spawn());
    Ok(())
}

/// How an owned worker ended.
#[derive(Debug, PartialEq, Eq)]
pub enum WorkerCompletion<T> {
    /// No worker was registered.
    Absent,
    /// The worker completed with a value.
    Completed(T),
    /// The worker was cancelled.
    Cancelled,
}

/// Why an owned worker could not be joined.
#[derive(Debug, thiserror::Error)]
pub enum WorkerCleanupError {
    /// The worker did not stop within the timeout.
    #[error("worker did not stop within {timeout:?}; ownership is retained and joining is still required")]
    TimedOut {
        /// The timeout.
        timeout: Duration,
    },
    /// The worker panicked.
    #[error("worker failed while joining: {0}")]
    Join(#[source] tokio::task::JoinError),
}

async fn wait<T>(
    task: &mut JoinHandle<T>,
    timeout: Duration,
) -> Result<WorkerCompletion<T>, WorkerCleanupError> {
    match tokio::time::timeout(timeout, &mut *task).await {
        Ok(Ok(value)) => Ok(WorkerCompletion::Completed(value)),
        Ok(Err(error)) if error.is_cancelled() => Ok(WorkerCompletion::Cancelled),
        Ok(Err(error)) => Err(WorkerCleanupError::Join(error)),
        Err(_) => Err(WorkerCleanupError::TimedOut { timeout }),
    }
}

/// Upper bound for observing an abort requested after a worker ignored its
/// cooperative stop. Async workers normally exit at their next suspension.
const ABORT_JOIN_GRACE: Duration = Duration::from_secs(1);

/// Removes a worker only after its exit has been observed.
///
/// A worker that does not stop within `timeout` is aborted, and the abort is
/// joined within a bounded grace so released resources are actually dropped
/// when this returns. Cancellation, or work that cannot observe the abort
/// (such as blocking work), retains the handle for the next cleanup attempt.
pub async fn join_owned_worker<T>(
    slot: &mut Option<JoinHandle<T>>,
    timeout: Duration,
) -> Result<WorkerCompletion<T>, WorkerCleanupError> {
    let result = join_owned_worker_gracefully(slot, timeout).await;
    if !matches!(result, Err(WorkerCleanupError::TimedOut { .. })) {
        return result;
    }
    let Some(task) = slot.as_mut() else {
        return result;
    };
    task.abort();
    let joined = wait(task, timeout.min(ABORT_JOIN_GRACE)).await;
    if matches!(joined, Err(WorkerCleanupError::TimedOut { .. })) {
        return result;
    }
    *slot = None;
    joined
}

/// Waits without aborting on timeout, retaining the owner for another join.
///
/// Use when the worker must finish draining children or submitted I/O, such as
/// an HTTP server's connections or a processor awaiting a blocking operation.
pub async fn join_owned_worker_gracefully<T>(
    slot: &mut Option<JoinHandle<T>>,
    timeout: Duration,
) -> Result<WorkerCompletion<T>, WorkerCleanupError> {
    let Some(task) = slot.as_mut() else {
        return Ok(WorkerCompletion::Absent);
    };
    let result = wait(task, timeout).await;
    if !matches!(result, Err(WorkerCleanupError::TimedOut { .. })) {
        *slot = None;
    }
    result
}

/// Requests cancellation and retains ownership until the worker has exited.
pub async fn cancel_owned_worker<T>(
    slot: &mut Option<JoinHandle<T>>,
    timeout: Duration,
) -> Result<WorkerCompletion<T>, WorkerCleanupError> {
    if let Some(task) = slot.as_ref() {
        task.abort();
    }
    join_owned_worker(slot, timeout).await
}

/// Cancels and joins forwarders without draining their ownership before awaiting.
///
/// Successfully joined handles are removed immediately, so cancelled cleanup
/// never polls an already-consumed join handle on retry.
pub async fn cancel_owned_workers(
    tasks: &mut Vec<JoinHandle<()>>,
    timeout: Duration,
) -> Result<(), WorkerCleanupError> {
    for task in tasks.iter() {
        task.abort();
    }
    while let Some(task) = tasks.last_mut() {
        let result = wait(task, timeout).await;
        if !matches!(result, Err(WorkerCleanupError::TimedOut { .. })) {
            tasks.pop();
        }
        result?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
