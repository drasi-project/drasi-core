// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

pub(crate) mod components;
pub(crate) mod creation;
pub(in crate::graph) mod ops;

use drasi_contracts::sync::MutexExt;
use futures::FutureExt;
use std::{
    ops::{Deref, DerefMut},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
};
use tokio::{sync::watch, task::JoinHandle};

use super::{
    DeploymentReport, DesiredMutation, Graph, GraphControl, GraphError, GraphRun, GraphSelection,
    ObservedGraph, OperationDeadline, OperationSummary, StartReport, TopologyBindings,
};
use crate::error::{DrasiError, Result};

/// A failed construction or registration whose clean-up failed too. It is the cause of a
/// `DrasiError::Internal`.
pub(crate) struct GraphCleanupError {
    cause: DrasiError,
    cleanup_error: DrasiError,
}
impl std::fmt::Debug for GraphCleanupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphCleanupError")
            .field("cause", &self.cause)
            .field("cleanup_error", &self.cleanup_error)
            .finish()
    }
}
impl std::fmt::Display for GraphCleanupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}; its cleanup did not complete: {}",
            self.cause, self.cleanup_error
        )
    }
}
impl std::error::Error for GraphCleanupError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

#[derive(Clone)]
enum DriverState {
    Initializing,
    Running,
    Finished(Option<crate::error::RetainedError>),
}

pub(super) struct GraphSlot(pub(super) Mutex<Option<Graph>>);
pub(super) struct GraphLease {
    slot: Arc<GraphSlot>,
    pub(super) graph: Option<Graph>,
}
impl GraphSlot {
    pub(super) fn take(self: &Arc<Self>) -> anyhow::Result<GraphLease> {
        let graph = self
            .0
            .lock_checked("graph ownership")?
            .take()
            .ok_or_else(|| anyhow::anyhow!("graph is already leased to its driver"))?;
        Ok(GraphLease {
            slot: self.clone(),
            graph: Some(graph),
        })
    }
}
impl Deref for GraphLease {
    type Target = Graph;
    // INVARIANT: leased graph
    #[allow(clippy::expect_used)]
    fn deref(&self) -> &Self::Target {
        self.graph.as_ref().expect("leased graph")
    }
}
impl DerefMut for GraphLease {
    // INVARIANT: leased graph
    #[allow(clippy::expect_used)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.graph.as_mut().expect("leased graph")
    }
}
impl Drop for GraphLease {
    fn drop(&mut self) {
        let mut slot = self.slot.0.lock_recover();
        *slot = self.graph.take();
    }
}

struct DriverPublication {
    state: watch::Sender<DriverState>,
    graph: String,
    finished: bool,
}
impl DriverPublication {
    fn finish(&mut self, outcome: anyhow::Result<()>) {
        self.state.send_replace(DriverState::Finished(
            outcome.err().map(crate::error::RetainedError::from),
        ));
        self.finished = true;
    }
}
impl Drop for DriverPublication {
    fn drop(&mut self) {
        if !self.finished {
            self.finish(Err(GraphError::Driver {
                graph: Arc::from(self.graph.as_str()),
                run_epoch: 0,
                source: anyhow::anyhow!(
                    "driver exited without a completion report; cleanup remains owned"
                ),
            }
            .into()));
        }
    }
}

struct Entry {
    id: String,
    graph: Arc<GraphSlot>,
    control: Arc<OnceLock<GraphControl>>,
    cancel: watch::Sender<bool>,
    driver: watch::Sender<DriverState>,
    task: tokio::sync::RwLock<Option<JoinHandle<()>>>,
    cleanup: tokio::sync::Mutex<()>,
    disposed: AtomicBool,
    deadline: super::ShutdownDeadline,
}

fn driver_result(result: std::result::Result<(), GraphError>) -> anyhow::Result<()> {
    match result {
        Ok(()) | Err(GraphError::Cancelled) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

async fn finish_driver(
    control: &GraphControl,
    mut run: Pin<&mut GraphRun<'_>>,
) -> anyhow::Result<()> {
    let mut failures = Vec::new();
    if control.observed().deployment.is_some() {
        // The existing driver owns and polls this drain even if a shutdown
        // waiter disappears. Keep real input owners live until producers stop.
        loop {
            let stop = control.stop_for_shutdown(control.desired_snapshot().revision);
            tokio::pin!(stop);
            let report = tokio::select! {
                result = &mut stop => result,
                result = &mut run => return driver_result(result),
            };
            match report {
                // A previously accepted edit may advance the revision before
                // Stop is admitted. This rejection occurs before stop effects.
                Err(GraphError::StaleRevision { expected, actual }) => {
                    log::debug!("Refreshing rejected shutdown revision {expected:?} to {actual:?}");
                    continue;
                }
                Err(GraphError::ControllerClosed) => return driver_result(run.await),
                Ok(report) if report.summary == OperationSummary::Completed => {}
                Ok(report) => failures.push(super::LifecycleReportError::Stop(report).into()),
                Err(error) => failures.push(error.into()),
            }
            break;
        }
    }
    // Deployment may still own an unfinished constructor. Preserve the
    // cancellation path and await all cleanup rather than waiting for readiness.
    control.cancel();
    if let Err(error) = driver_result(run.await) {
        failures.push(error);
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(crate::error::OperationFailures::new("graph shutdown failed", failures).into())
    }
}

impl Entry {
    // INVARIANT: new instance owns a vacant driver slot
    #[allow(clippy::expect_used)]
    fn new(mut graph: Graph, instance: &str) -> Arc<Self> {
        let id = graph.snapshot().id.to_string();
        graph.set_execution_scope(Arc::from(instance));
        let deadline = graph.shutdown_deadline();
        let graph = Arc::new(GraphSlot(Mutex::new(Some(graph))));
        let control = Arc::new(OnceLock::new());
        let (cancel, mut cancellation) = watch::channel(false);
        let (driver, _) = watch::channel(DriverState::Initializing);
        let slot = graph.clone();
        let publish_control = control.clone();
        let mut publication = DriverPublication {
            state: driver.clone(),
            graph: id.clone(),
            finished: false,
        };
        let entry = Arc::new(Self {
            id,
            graph,
            control,
            cancel,
            driver,
            task: tokio::sync::RwLock::new(None),
            cleanup: tokio::sync::Mutex::new(()),
            disposed: AtomicBool::new(false),
            deadline,
        });
        let work =
            async move {
                let outcome = std::panic::AssertUnwindSafe(async {
                let mut graph = slot.take()?;
                let run = graph.run()?;
                let control = run.control();
                publish_control
                    .set(control.clone())
                    .map_err(|_| anyhow::anyhow!("driver control already published"))?;
                publication.state.send_replace(DriverState::Running);
                tokio::pin!(run);
                tokio::select! {
                    biased;
                    _ = async { let _ = cancellation.wait_for(|cancelled| *cancelled).await; } => {
                        finish_driver(&control, run.as_mut()).await
                    }
                    result = &mut run => driver_result(result),
                }
            }).catch_unwind().await.unwrap_or_else(|payload| {
                Err(GraphError::Driver {
                    graph: Arc::from(publication.graph.as_str()),
                    run_epoch: 0,
                    source: super::ComponentPanic::new(anyhow::anyhow!(
                        "{}",
                        super::bounded_panic_message(payload)
                    )).into(),
                }.into())
            });
                publication.finish(outcome);
            };
        let scope =
            crate::observability::ExecutionScope::capture().with_context(Default::default());
        drasi_contracts::runtime::workers::try_spawn_owned_worker(&entry.task, scope.scope(work))
            .expect("new instance owns a vacant driver slot");
        entry
    }

    async fn ready(self: &Arc<Self>) -> Result<GraphHandle> {
        let mut state = self.driver.subscribe();
        state
            .wait_for(|state| !matches!(state, DriverState::Initializing))
            .await
            .map_err(|error| operation_cause(&self.id, "deploy", error))?;
        if self.control.get().is_none() {
            if let DriverState::Finished(Some(error)) = &*self.driver.borrow() {
                return Err(operation_cause(&self.id, "deploy", error.clone()));
            }
            return Err(operation(
                &self.id,
                "deploy",
                "driver failed before publishing its control",
            ));
        }
        Ok(GraphHandle {
            entry: self.clone(),
        })
    }

    fn request_shutdown(&self) {
        self.cancel.send_replace(true);
    }

    /// Requests the shutdown. The end of the run counts in `deadline`.
    fn request_shutdown_until(&self, deadline: &OperationDeadline) {
        *self.deadline.lock_recover() = Some(deadline.clone());
        self.request_shutdown();
    }

    async fn shutdown(&self, deadline: &OperationDeadline) -> Result<()> {
        const JOINING: &str = "joining graph cleanup";
        let timed_out = |error: GraphError| operation_cause(&self.id, "shutdown", error);
        self.request_shutdown_until(deadline);
        let cleanup = deadline.wait(JOINING, true, self.cleanup.lock()).await;
        let _cleanup = cleanup.map_err(timed_out)?;
        if self.disposed.load(Ordering::Acquire) {
            return Ok(());
        }
        let task = deadline.wait(JOINING, true, self.task.write()).await;
        let mut task = task.map_err(timed_out)?;
        let joined = if let Some(handle) = task.as_mut() {
            let result = deadline.wait(JOINING, true, handle).await;
            let result = result.map_err(timed_out)?;
            *task = None;
            result.map_err(|error| operation_cause(&self.id, "join", error))
        } else {
            Ok(())
        };
        drop(task);
        let mut graph = self
            .graph
            .take()
            .map_err(|error| operation_cause(&self.id, "shutdown", error))?;
        graph
            .dispose_until(deadline)
            .await
            .map_err(|error| operation_cause(&self.id, "dispose", error))?;
        graph.graph.take();
        self.disposed.store(true, Ordering::Release);
        joined?;
        if let DriverState::Finished(Some(error)) = &*self.driver.borrow() {
            // What the run did not clean up within the limit is cleaned up now.
            if !only_ran_out_of_time(error) {
                return Err(operation_cause(&self.id, "shutdown", error.clone()));
            }
        }
        Ok(())
    }

    async fn shutdown_completion(&self) -> crate::ShutdownCompletion {
        let _cleanup = self.cleanup.lock().await;
        // Published only after the actual driver join and successful disposal
        // of the graph and its owned resources, independently of driver errors.
        if self.disposed.load(Ordering::Acquire) && self.task.read().await.is_none() {
            crate::ShutdownCompletion::Complete
        } else {
            crate::ShutdownCompletion::Incomplete
        }
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.request_shutdown();
        if let Some(task) = self.task.get_mut().take() {
            task.abort();
            if !self.disposed.load(Ordering::Acquire) {
                log::warn!("Computation {} dropped without awaited shutdown; asynchronous plugin cleanup is not guaranteed", self.id);
            }
        }
    }
}

/// Whether a run ended with no other problem than a clean-up that met its time limit.
fn only_ran_out_of_time(error: &(dyn std::error::Error + 'static)) -> bool {
    let failures = error.downcast_ref::<crate::error::OperationFailures>();
    if let Some(failures) = failures.map(crate::error::OperationFailures::failures) {
        let mut failures = failures.iter();
        return failures.len() > 0 && failures.all(|it| only_ran_out_of_time(it.as_ref()));
    }
    match error.downcast_ref::<GraphError>() {
        Some(GraphError::LifecycleTimeout(_)) => true,
        Some(GraphError::Cleanup { primary, errors }) => {
            matches!(primary.as_deref(), None | Some(GraphError::Cancelled))
                && !errors.is_empty()
                && errors.iter().all(|it| only_ran_out_of_time(it))
        }
        Some(_) => false,
        None => error.source().is_some_and(only_ran_out_of_time),
    }
}

/// Whether a failed shutdown is terminal: every retained cause is a component
/// cleanup hook that returned a failure the host does not retry (not a
/// retryable or cancelled `LifecycleError`, a timeout, or any other uncertain
/// outcome). No processing worker remains behind such a failure, so retrying
/// cannot change it and its storage owners need not be retained for a retry.
pub(crate) fn shutdown_failure_is_terminal(error: &anyhow::Error) -> bool {
    fn terminal_chain(error: &(dyn std::error::Error + 'static)) -> bool {
        let mut current = Some(error);
        while let Some(error) = current {
            if let Some(error) = error.downcast_ref::<GraphError>() {
                return terminal_graph(error);
            }
            if let Some(failures) = error.downcast_ref::<crate::error::OperationFailures>() {
                return !failures.failures().is_empty()
                    && failures
                        .failures()
                        .iter()
                        .all(|failure| terminal_chain(failure.as_ref()));
            }
            current = error.source();
        }
        false
    }
    fn terminal_graph(error: &GraphError) -> bool {
        match error {
            GraphError::Cleanup { primary, errors } => {
                !errors.is_empty()
                    && primary.as_deref().is_none_or(terminal_graph)
                    && errors.iter().all(terminal_graph)
            }
            GraphError::Reported { cause } => terminal_graph(cause),
            GraphError::Component { source, .. } => source.chain().all(|cause| {
                !cause
                    .downcast_ref::<drasi_contracts::component::lifecycle::LifecycleError>()
                    .is_some_and(|error| error.is_retryable())
                    && cause
                        .downcast_ref::<super::LifecycleTimeoutError>()
                        .is_none()
                    && cause
                        .downcast_ref::<GraphError>()
                        .is_none_or(terminal_graph)
            }),
            _ => false,
        }
    }
    terminal_chain(error.as_ref())
}

fn operation(id: &str, action: &str, error: impl std::fmt::Display) -> DrasiError {
    DrasiError::operation_failed(
        "graph",
        crate::error::OperationSubject::Graph(id.to_owned()),
        action,
        error.to_string(),
    )
}

fn operation_cause(id: &str, action: &str, error: impl Into<anyhow::Error>) -> DrasiError {
    let error = error.into();
    operation(id, action, &error).with_cause(error)
}

/// An instance-owned graph handle. The underlying controller remains the only
/// graph state writer; this handle does not acquire a graph lock while it runs.
#[derive(Clone)]
pub(crate) struct GraphHandle {
    entry: Arc<Entry>,
}

impl GraphHandle {
    pub(crate) fn id(&self) -> &str {
        &self.entry.id
    }
    // INVARIANT: published graph control
    #[allow(clippy::expect_used)]
    pub(crate) fn control(&self) -> GraphControl {
        self.entry
            .control
            .get()
            .expect("published graph control")
            .clone()
    }
    pub(crate) fn observed(&self) -> Arc<ObservedGraph> {
        self.control().observed()
    }
    pub(crate) async fn deployment(&self) -> Result<DeploymentReport> {
        self.control()
            .deployment_report()
            .await
            .map_err(|error| operation_cause(self.id(), "deploy", error))
    }
    pub(crate) async fn start(&self) -> Result<StartReport> {
        if *self.entry.cancel.borrow() {
            return Err(DrasiError::invalid_state("graph driver has been shut down"));
        }
        self.deployment().await?;
        let control = self.control();
        let exhausted: Vec<_> = control
            .observed()
            .components
            .iter()
            .filter(|(_, state)| state.exhausted)
            .map(|(id, _)| id.clone())
            .collect();
        if !exhausted.is_empty() {
            let preview = control
                .preview(
                    control.desired_snapshot().revision,
                    vec![DesiredMutation::Restart(GraphSelection::Exact(exhausted))],
                )
                .await
                .map_err(|error| operation_cause(self.id(), "preview restart", error))?;
            let result = control
                .reconcile(preview, TopologyBindings::default())
                .await
                .map_err(|error| operation_cause(self.id(), "restart", error))?;
            if result.summary != OperationSummary::Completed {
                return Err(operation_cause(
                    self.id(),
                    "restart",
                    super::LifecycleReportError::Reconciliation(result),
                ));
            }
        }
        control
            .start_components(control.desired_snapshot().revision, GraphSelection::All)
            .await
            .map_err(|error| operation_cause(self.id(), "start", error))
    }
    /// Shuts the graph down as a part of the shutdown that `deadline` limits.
    pub(crate) async fn shutdown_until(&self, deadline: &OperationDeadline) -> Result<()> {
        self.entry.shutdown(deadline).await
    }

    pub(crate) async fn shutdown_completion(&self) -> crate::ShutdownCompletion {
        self.entry.shutdown_completion().await
    }
}

/// Instance lifecycle state that is read and changed only while
/// [`InstanceGraph::lifecycle`] is held.
#[derive(Debug, Default)]
pub(crate) struct InstanceLifecycle {
    /// The last stop failed, timed out, or was cancelled. Completed attempts
    /// report Stopped; interrupted waits retain the prior running flag. Either
    /// way, retry cleanup before permitting restart.
    pub(crate) stop_incomplete: bool,
}

pub(crate) struct InstanceGraph {
    /// Serializes instance-wide lifecycle operations.
    pub(crate) lifecycle: Arc<tokio::sync::Mutex<InstanceLifecycle>>,
    startup_task: tokio::sync::RwLock<Option<JoinHandle<()>>>,
    stop_epoch: watch::Sender<u64>,
    instance_id: String,
    entry: Mutex<Option<Arc<Entry>>>,
    closed: AtomicBool,
}

impl InstanceGraph {
    pub(crate) fn new(instance_id: String) -> Self {
        Self {
            lifecycle: Arc::default(),
            startup_task: tokio::sync::RwLock::new(None),
            stop_epoch: watch::channel(0).0,
            instance_id,
            entry: Mutex::new(None),
            closed: AtomicBool::new(false),
        }
    }

    pub(crate) fn startup_cancellation(&self) -> StartupCancellation {
        let changes = self.stop_epoch.subscribe();
        let epoch = *changes.borrow();
        StartupCancellation {
            changes,
            epoch,
            owner: Arc::from(self.instance_id.as_str()),
        }
    }

    // INVARIANT: instance stop epoch exhausted
    #[allow(clippy::expect_used)]
    pub(crate) fn interrupt_startup(&self) {
        self.stop_epoch.send_modify(|epoch| {
            *epoch = epoch.checked_add(1).expect("instance stop epoch exhausted");
        });
    }

    pub(crate) fn spawn_startup(
        &self,
        work: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> anyhow::Result<()> {
        let scope = crate::observability::ExecutionScope::capture();
        drasi_contracts::runtime::workers::try_spawn_owned_worker(
            &self.startup_task,
            scope.scope(work),
        )?;
        Ok(())
    }

    pub(crate) async fn join_startup(&self) -> anyhow::Result<()> {
        let mut slot = self.startup_task.write().await;
        if let Some(task) = slot.as_mut() {
            let result = task.await;
            *slot = None;
            result?;
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct StartupCancellation {
    changes: watch::Receiver<u64>,
    epoch: u64,
    owner: Arc<str>,
}

impl StartupCancellation {
    pub(crate) fn is_cancelled(&self) -> bool {
        *self.changes.borrow() != self.epoch
    }

    pub(crate) async fn cancelled(&mut self) {
        let _ = self.changes.wait_for(|epoch| *epoch != self.epoch).await;
    }

    pub(crate) fn error(&self) -> anyhow::Error {
        super::StartupSupersededError {
            owner: self.owner.clone(),
        }
        .into()
    }

    /// DrasiLib's one race of Host-side work against cancellation: runs
    /// `work` until it completes or a later stop supersedes this startup,
    /// which drops `work` and returns [`Self::error`]. Cancellation wins a
    /// tie. Lifecycle deadlines are enforced by the graph, not here.
    ///
    /// The Host SDK's plugin proxy (`RemoteComponent::lifecycle`) races a
    /// plugin operation against the hook's cancellation token instead, and
    /// deliberately lets an already completed reply win the tie, because the
    /// plugin has then applied it. Plugin-side work uses
    /// `OperationScope::run`, which also enforces the deadline.
    pub(crate) async fn run<R>(
        &mut self,
        work: impl std::future::Future<Output = R>,
    ) -> anyhow::Result<R> {
        tokio::select! {
            biased;
            _ = self.cancelled() => Err(self.error()),
            result = work => Ok(result),
        }
    }
}

/// Shuts down an instance that was not built, which failed with `error`.
pub(crate) async fn cleanup_failed_instance(
    core: crate::DrasiLib,
    error: DrasiError,
) -> DrasiError {
    after_cleanup(error, core.shutdown().await.result)
}

/// The answer for `cause` after the cleanup that followed it.
fn after_cleanup(cause: DrasiError, cleanup: Result<()>) -> DrasiError {
    match cleanup {
        Ok(()) => cause,
        Err(cleanup_error) => DrasiError::Internal(anyhow::Error::new(GraphCleanupError {
            cause,
            cleanup_error,
        })),
    }
}

impl InstanceGraph {
    /// Requests the shutdown of the graph, which counts in `deadline`.
    pub(crate) fn request_shutdown(&self, deadline: &OperationDeadline) {
        self.interrupt_startup();
        self.closed.store(true, Ordering::Release);
        let entry = self.entry.lock_recover();
        if let Some(entry) = entry.as_ref() {
            entry.request_shutdown_until(deadline);
        }
    }
    pub(crate) async fn initialize(&self, graph: Graph) -> Result<GraphHandle> {
        let entry = {
            let mut current = self
                .entry
                .lock_checked("instance graph ownership")
                .map_err(anyhow::Error::from)?;
            if current.is_some() || self.closed.load(Ordering::Acquire) {
                return Err(DrasiError::invalid_state(
                    "instance graph is already initialized or closed",
                ));
            }
            let entry = Entry::new(graph, &self.instance_id);
            *current = Some(entry.clone());
            entry
        };
        entry.ready().await
    }
    pub(crate) async fn get(&self) -> Result<GraphHandle> {
        let entry = self
            .entry
            .lock_checked("instance graph ownership")
            .map_err(anyhow::Error::from)?
            .clone()
            .ok_or_else(|| DrasiError::invalid_state("instance graph is not initialized"))?;
        entry.ready().await
    }
    /// Shuts the graph down when the instance itself is gone. The limit is the one of the graph.
    pub(crate) async fn shutdown(&self) -> anyhow::Result<()> {
        let entry = self.entry.lock_recover().clone();
        let control = entry.as_ref().and_then(|entry| entry.control.get());
        let deadline = match control {
            Some(control) => control.shutdown_deadline()?,
            None => {
                let limit = super::DEFAULT_SHUTDOWN_TIMEOUT;
                OperationDeadline::new(self.instance_id.as_str(), "shutdown", limit)?
            }
        };
        self.shutdown_until(&deadline).await
    }

    /// Shuts the graph down as a part of the shutdown that `deadline` limits.
    pub(crate) async fn shutdown_until(&self, deadline: &OperationDeadline) -> anyhow::Result<()> {
        self.request_shutdown(deadline);
        let startup = self.join_startup();
        deadline
            .wait("joining the start of the instance", true, startup)
            .await??;
        let entry = self
            .entry
            .lock_checked("instance graph ownership")
            .map_err(anyhow::Error::from)?
            .clone();
        if let Some(entry) = entry {
            entry.shutdown(deadline).await?;
        }
        Ok(())
    }

    pub(crate) async fn shutdown_completion(&self) -> anyhow::Result<crate::ShutdownCompletion> {
        if self.startup_task.read().await.is_some() {
            return Ok(crate::ShutdownCompletion::Incomplete);
        }
        let entry = self
            .entry
            .lock_checked("instance graph ownership")
            .map_err(anyhow::Error::from)?
            .clone();
        Ok(match entry {
            Some(entry) => entry.shutdown_completion().await,
            None => crate::ShutdownCompletion::Complete,
        })
    }
}

impl Drop for InstanceGraph {
    fn drop(&mut self) {
        if let Some(entry) = self.entry.get_mut_recover().as_ref() {
            entry.request_shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::ResourceId;
    use crate::graph::{ComponentId, PluginIdentity};
    use crate::test_fixtures::scripted::graph_source;
    use drasi_scripted_components::{Hook, Scripts};

    async fn shutdown_after_accepted_revision_change() -> anyhow::Result<()> {
        let id = ComponentId::generate();
        let scripts = Scripts::new();
        let idle = scripts.script("idle");
        let (specification, component_type) = graph_source(id.clone());
        let mut graph = Graph::builder(scripts.instance().as_str())
            .component(
                super::super::ComponentName::try_new("idle")?,
                specification,
                component_type,
            )
            .build()?;
        let run = graph.start()?;
        let control = run.control();
        tokio::pin!(run);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::select! {
                report = control.startup_report() => {
                    assert_eq!(report?.summary, OperationSummary::Completed);
                    Ok(())
                }
                result = &mut run => anyhow::bail!("driver ended during startup: {result:?}"),
            }
        })
        .await??;
        let revision = control.desired_snapshot().revision;
        let generation = control.component_handle_by_id(&id)?.generation();
        let plugin = PluginIdentity {
            id: "idle-plugin".into(),
            version: "1".into(),
        };
        // The graph takes it before the shutdown, and has another revision then.
        control.observe_plugin(&id, generation, plugin)?;
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            finish_driver(&control, run.as_mut()),
        )
        .await??;
        assert!(control.desired_snapshot().revision.0 > revision.0);
        assert_eq!(idle.count(Hook::Stop), 1);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn shutdown_retries_only_rejected_revision_on_current_thread() -> anyhow::Result<()> {
        shutdown_after_accepted_revision_change().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_retries_only_rejected_revision_on_multiple_threads() -> anyhow::Result<()> {
        shutdown_after_accepted_revision_change().await
    }

    async fn shutdown_after_external_cancellation() -> anyhow::Result<()> {
        for _ in 0..8 {
            let scripts = Scripts::new();
            let idle = scripts.script("idle");
            let (specification, component_type) = graph_source(ComponentId::generate());
            let graph = Graph::builder(scripts.instance().as_str())
                .component(
                    super::super::ComponentName::try_new("idle")?,
                    specification,
                    component_type,
                )
                .build()?;
            let entry = Entry::new(graph, scripts.instance().as_str());
            let handle = entry.ready().await?;
            let control = handle.control();
            assert_eq!(
                control
                    .start_components(control.desired_snapshot().revision, GraphSelection::All)
                    .await?
                    .summary,
                OperationSummary::Completed
            );
            control.cancel();
            let limit = std::time::Duration::from_secs(5);
            let deadline = OperationDeadline::new("instance", "shutdown", limit)?;
            entry.shutdown(&deadline).await?;
            assert_eq!(idle.count(Hook::Stop), 1);
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn shutdown_after_cancel_awaits_terminal_result_on_current_thread() -> anyhow::Result<()>
    {
        shutdown_after_external_cancellation().await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_after_cancel_awaits_terminal_result_on_multiple_threads() -> anyhow::Result<()>
    {
        shutdown_after_external_cancellation().await
    }

    async fn shutdown_outcome_joins_failed_graph_driver() -> anyhow::Result<()> {
        let core = crate::DrasiLib::builder()
            .with_definition_yaml("version: 1\ninstance: {shutdownTimeoutMs: 2000}")
            .build()
            .await?;
        let entry = core.instance_graph.entry.lock().unwrap().clone().unwrap();
        {
            let task = entry.task.read().await;
            task.as_ref().unwrap().abort();
        }
        let outcome = core.shutdown().await;
        assert!(matches!(
            outcome.completion,
            crate::ShutdownCompletion::Complete
        ));
        let error = outcome.result.unwrap_err();
        assert!(error
            .downcast_ref::<tokio::task::JoinError>()
            .expect("preserve the actual graph driver join failure")
            .is_cancelled());
        assert!(entry.task.read().await.is_none());
        assert!(entry.graph.0.lock().unwrap().is_none());
        let outcome = core.shutdown().await;
        assert!(matches!(
            outcome.completion,
            crate::ShutdownCompletion::Complete
        ));
        core.shutdown().await.result?;
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn shutdown_outcome_failed_graph_driver_current_thread() -> anyhow::Result<()> {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            shutdown_outcome_joins_failed_graph_driver(),
        )
        .await?
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_outcome_failed_graph_driver_multi_thread() -> anyhow::Result<()> {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            shutdown_outcome_joins_failed_graph_driver(),
        )
        .await?
    }

    #[test]
    fn driver_watch_retains_graph_and_provider_causes_across_clones() {
        let error = GraphError::ResourceCleanup {
            resource: ResourceId::try_new("state").unwrap(),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied").into(),
        };
        let state = DriverState::Finished(Some(crate::error::RetainedError::from(
            anyhow::Error::new(error),
        )));
        let retained = state.clone();
        drop(state);
        let DriverState::Finished(Some(cause)) = retained else {
            panic!("driver failure was lost");
        };
        let error = operation_cause("instance", "shutdown", cause);
        assert!(matches!(
            error.downcast_ref::<GraphError>(),
            Some(GraphError::ResourceCleanup { .. })
        ));
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
}
