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

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};

use crate::graph::{ComponentId, EdgeDefinition, GraphError, ResourceId};

pub const DEFAULT_STARTUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);
pub const DEFAULT_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
pub const DEFAULT_CONSTRUCTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
pub const DEFAULT_RESOURCE_CONSTRUCTION_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(30);
pub const DEFAULT_CLEANUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
pub const DEFAULT_ACTIVATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);
/// How many times the graph tries a failed component again by itself before
/// it waits for a request (`RETRY_LIMIT` in `spec/component_state.qnt`).
pub const DEFAULT_RETRY_LIMIT: u32 = 5;
/// A failure this long after the graph last tried a component again starts
/// the count of its retries again.
pub const DEFAULT_RETRY_RESET_AFTER: std::time::Duration = std::time::Duration::from_secs(600);

/// A caller's lifecycle deadline expired; accepted work remains owned by the graph.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{operation} for '{owner}' exceeded {timeout:?} while {phase} (accepted={accepted}); inspect current state and retry cleanup for unfinished work")]
pub struct LifecycleTimeoutError {
    pub owner: Arc<str>,
    pub operation: &'static str,
    pub phase: &'static str,
    pub timeout: std::time::Duration,
    pub accepted: bool,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("instance '{owner}' startup superseded by stop or shutdown")]
pub(crate) struct StartupSupersededError {
    pub owner: Arc<str>,
}

#[derive(Clone)]
pub(crate) struct OperationDeadline {
    owner: Arc<str>,
    operation: &'static str,
    timeout: std::time::Duration,
    expires: tokio::time::Instant,
}

impl OperationDeadline {
    pub(crate) fn operation(&self) -> &'static str {
        self.operation
    }
    pub(crate) fn new(
        owner: impl Into<Arc<str>>,
        operation: &'static str,
        timeout: std::time::Duration,
    ) -> crate::graph::GraphResult<Self> {
        let expires = tokio::time::Instant::now()
            .checked_add(timeout)
            .filter(|_| !timeout.is_zero())
            .ok_or_else(|| {
                GraphError::topology(format!(
                    "{operation} timeout must be positive and representable"
                ))
            })?;
        Ok(Self {
            owner: owner.into(),
            operation,
            timeout,
            expires,
        })
    }

    pub(crate) async fn wait<T>(
        &self,
        phase: &'static str,
        accepted: bool,
        work: impl std::future::Future<Output = T>,
    ) -> crate::graph::GraphResult<T> {
        let expired = || {
            GraphError::LifecycleTimeout(LifecycleTimeoutError {
                owner: self.owner.clone(),
                operation: self.operation,
                phase,
                timeout: self.timeout,
                accepted,
            })
        };
        if tokio::time::Instant::now() >= self.expires {
            return Err(expired());
        }
        tokio::time::timeout_at(self.expires, work)
            .await
            .map_err(|_| expired())
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct GraphRevision(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ComponentGeneration(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct OperationEpoch(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum RealizationState {
    Pending,
    Creating,
    Created,
    Blocked,
    CreationFailed,
    /// The graph disposes the object, or deletes a node that has none. The
    /// node leaves this value when it is deleted, or for `Pending` when the
    /// object is gone and the node stays (a replacement or a shutdown).
    Disposing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ComponentLifecycle {
    Stopped,
    Starting,
    Running,
    Quiescing,
    Quiesced,
    Stopping,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ComponentHealth {
    Unknown,
    Healthy,
    Degraded,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum BindingState {
    Declared,
    Binding,
    Bound,
    Failed,
    Draining,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum DataAvailability {
    Unknown,
    Idle,
    Available,
    Unavailable,
    Exhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum FailurePhase {
    Validation,
    Creation,
    Binding,
    Activation,
    Processing,
    Stop,
    Removal,
    Control,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureDisposition {
    Retryable,
    Terminal,
}

/// Marks an unwinding extension failure as damage to its construction generation.
///
/// Adapters which catch a panic outside Rust (including a plugin ABI)
/// should return this cause. Successful cleanup does not authorize reuse of the
/// object; replacement requires a new, independently constructed generation.
#[derive(Debug, thiserror::Error)]
#[error("component panicked; its generation is quarantined: {source}")]
pub struct ComponentPanic {
    #[source]
    pub source: anyhow::Error,
}

impl ComponentPanic {
    pub fn new(source: impl Into<anyhow::Error>) -> Self {
        Self {
            source: source.into(),
        }
    }
}

/// Bounded diagnostics for an unwind caught by the graph-owned task boundary.
#[derive(Debug, thiserror::Error)]
#[error("component {component} generation {generation:?} operation {operation:?} panicked during {phase:?}: {message}")]
pub struct ComponentUnwind {
    pub component: ComponentId,
    pub generation: ComponentGeneration,
    pub operation: OperationEpoch,
    pub phase: FailurePhase,
    pub message: String,
}

/// Interrupted mutable work has no rollback proof. Cleanup may release its
/// resources, but only replacement can authorize another construction generation.
#[derive(Debug, thiserror::Error)]
#[error("component {component} generation {generation:?} operation {operation:?} was interrupted during {phase:?} ({reason}); its generation is quarantined")]
pub struct ComponentInterrupted {
    pub component: ComponentId,
    pub generation: ComponentGeneration,
    pub operation: OperationEpoch,
    pub phase: FailurePhase,
    pub reason: &'static str,
}

/// Bounded diagnostics for a graph-owned resource callback's unwind.
#[derive(Debug, thiserror::Error)]
#[error("resource {resource} generation {generation} operation {operation:?} panicked during {phase:?}: {message}")]
pub(crate) struct ResourceUnwind {
    pub resource: ResourceId,
    pub generation: u64,
    pub operation: OperationEpoch,
    pub phase: FailurePhase,
    pub message: String,
}

pub(crate) fn bounded_panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    let message = if let Some(message) = payload.downcast_ref::<String>() {
        message.as_str()
    } else if let Some(message) = payload.downcast_ref::<&str>() {
        message
    } else {
        "non-string panic payload"
    };
    let mut end = message.len().min(2048);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    let message = message[..end].to_owned();
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload))) {
        // Do not recursively destroy an adversarial payload from a second panic.
        std::mem::forget(payload);
    }
    message
}

/// A classified operation failure. Retryability never proves rollback or cleanup.
#[derive(Debug, thiserror::Error)]
#[error("{source}")]
pub struct ComponentOperationError {
    pub disposition: FailureDisposition,
    #[source]
    pub source: anyhow::Error,
}

impl ComponentOperationError {
    pub fn new(disposition: FailureDisposition, source: impl Into<anyhow::Error>) -> Self {
        Self {
            disposition,
            source: source.into(),
        }
    }
}

pub(crate) fn operation_failure_disposition(error: &anyhow::Error) -> FailureDisposition {
    if error
        .chain()
        .take(64)
        .any(|cause| cause.is::<ComponentPanic>() || cause.is::<ComponentInterrupted>())
    {
        return FailureDisposition::Terminal;
    }
    for cause in error.chain().take(32) {
        let kind = cause
            .downcast_ref::<crate::graph::LifecycleError>()
            .map(crate::graph::LifecycleError::kind)
            .or_else(|| {
                cause
                    .downcast_ref::<drasi_contracts::ClassifiedError>()
                    .map(drasi_contracts::ClassifiedError::kind)
            });
        if let Some(kind) = kind {
            return if kind.is_retryable() {
                FailureDisposition::Retryable
            } else {
                FailureDisposition::Terminal
            };
        }
        if let Some(error) = cause.downcast_ref::<ComponentOperationError>() {
            return error.disposition;
        }
        if let Some(error) = cause.downcast_ref::<crate::graph::ComponentCreationError>() {
            return error.disposition;
        }
        if let Some(error) = cause.downcast_ref::<GraphError>() {
            return error.failure_disposition();
        }
        if let Some(error) = cause.downcast_ref::<crate::graph::PipeError>() {
            return pipe_failure_disposition(error);
        }
        // A live suffix that overflowed before its read's cut is captured
        // again, with a new starting state, at the next start.
        if cause.is::<crate::graph::bootstrap::window::WindowGap>() {
            return FailureDisposition::Retryable;
        }
        if let Some(error) = cause.downcast_ref::<drasi_core::graph::QueryExecutionError>() {
            use drasi_core::graph::QueryExecutionError;
            match error {
                QueryExecutionError::Rollback { .. }
                | QueryExecutionError::RecoveryRequired
                | QueryExecutionError::TransactionMismatch
                | QueryExecutionError::AtomicOutputUnsupported => {
                    return FailureDisposition::Terminal
                }
                QueryExecutionError::OperationInProgress => return FailureDisposition::Retryable,
                QueryExecutionError::Index(error) => {
                    if let Some(disposition) = index_failure_disposition(error) {
                        return disposition;
                    }
                }
                QueryExecutionError::Build(_) | QueryExecutionError::Evaluation(_) => {}
            }
        }
        if cause.is::<crate::graph::DeliveryError>() {
            // A delivery failure that reached the node is one the reaction's
            // failure policy did not resolve in place.
            return FailureDisposition::Terminal;
        }
        if let Some(error) = cause.downcast_ref::<drasi_core::interface::IndexError>() {
            if let Some(disposition) = index_failure_disposition(error) {
                return disposition;
            }
        }
        if let Some(error) = cause.downcast_ref::<std::io::Error>() {
            return match error.kind() {
                std::io::ErrorKind::Interrupted
                | std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::NotConnected
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::AddrInUse => FailureDisposition::Retryable,
                _ => FailureDisposition::Terminal,
            };
        }
    }
    FailureDisposition::Terminal
}

fn index_failure_disposition(
    error: &drasi_core::interface::IndexError,
) -> Option<FailureDisposition> {
    use drasi_core::interface::IndexError;
    match error {
        IndexError::IoError | IndexError::ConnectionFailed(_) => {
            Some(FailureDisposition::Retryable)
        }
        IndexError::Other(_) => None,
        IndexError::NotSupported
        | IndexError::ArchiveNotEnabled
        | IndexError::CorruptedData
        | IndexError::UnknownStore(_) => Some(FailureDisposition::Terminal),
    }
}

impl GraphError {
    pub(crate) fn damages_generation(&self) -> bool {
        use std::error::Error;
        let mut cause: Option<&(dyn Error + 'static)> = Some(self);
        for _ in 0..64 {
            let Some(error) = cause else {
                break;
            };
            if error.is::<ComponentPanic>() || error.is::<ComponentInterrupted>() {
                return true;
            }
            if let Some(GraphError::Cleanup { primary, errors }) = error.downcast_ref() {
                return primary
                    .as_ref()
                    .is_some_and(|error| error.damages_generation())
                    || errors.iter().any(GraphError::damages_generation);
            }
            cause = error.source();
        }
        false
    }

    /// Classifies reported work. A component-returned error never authorizes killing the driver.
    pub(crate) fn failure_disposition(&self) -> FailureDisposition {
        use FailureDisposition::{Retryable, Terminal};
        match self {
            Self::Creation { disposition, .. } => *disposition,
            Self::Component { source, .. }
            | Self::ReferenceResolution { source }
            | Self::Driver { source, .. }
            | Self::ResourceCreation { source, .. }
            | Self::ResourceCleanup { source, .. } => operation_failure_disposition(source),
            Self::Reported { cause } => cause.failure_disposition(),
            Self::AdditionRejected { cause, .. } => cause.failure_disposition(),
            Self::Pipe { source, .. } => pipe_failure_disposition(source),
            Self::PipeDefinition(error) => pipe_failure_disposition(&error.source),
            Self::Forward {
                accepted_branches,
                source,
                ..
            } => {
                if *accepted_branches == 0 {
                    pipe_failure_disposition(&source.error)
                } else {
                    Terminal
                }
            }
            Self::Cleanup { primary, errors } => {
                let mut causes = primary
                    .iter()
                    .map(|cause| cause.as_ref())
                    .chain(errors.iter());
                if primary.is_none() && errors.is_empty()
                    || causes.any(|cause| cause.failure_disposition() == Terminal)
                {
                    Terminal
                } else {
                    Retryable
                }
            }
            Self::Control(error) => match error {
                crate::graph::ControlError::QueueFull { .. } => Retryable,
                crate::graph::ControlError::InvalidCapacity { .. }
                | crate::graph::ControlError::PlaneClosed
                | crate::graph::ControlError::Closed { .. }
                | crate::graph::ControlError::NotNeighbor { .. }
                | crate::graph::ControlError::StaleComponent { .. }
                | crate::graph::ControlError::StaleConnection { .. }
                | crate::graph::ControlError::SelfConnection { .. }
                | crate::graph::ControlError::PayloadTooLarge { .. }
                | crate::graph::ControlError::PayloadTooDeep { .. }
                | crate::graph::ControlError::InvalidPayload { .. }
                | crate::graph::ControlError::Poisoned(_) => Terminal,
            },
            Self::StaleRevision { .. }
            | Self::StalePreview { .. }
            | Self::OperationInProgress
            | Self::ObservationQueueFull
            | Self::ReconciliationTimeout
            | Self::LifecycleTimeout(_)
            | Self::StartupIncomplete
            | Self::DependencyUnavailable { .. }
            | Self::CreationStopped { .. }
            | Self::StartSuperseded { .. }
            | Self::StopTimeout { .. }
            | Self::Cancelled => Retryable,
            Self::RequestRefused { .. } => Terminal,
            Self::Contract(_)
            | Self::Recovery(_)
            | Self::Validation { .. }
            | Self::Incompatible { .. }
            | Self::DuplicateComponentId { .. }
            | Self::DuplicateComponentName { .. }
            | Self::ExternalComponentId { .. }
            | Self::Topology { .. }
            | Self::Internal { .. }
            | Self::InvalidState { .. }
            | Self::StaleGeneration
            | Self::ControllerClosed
            | Self::Poisoned(_)
            | Self::Emission { .. } => Terminal,
        }
    }
}

fn pipe_failure_disposition(error: &crate::graph::PipeError) -> FailureDisposition {
    match error {
        crate::graph::PipeError::Backend(source) => operation_failure_disposition(source),
        crate::graph::PipeError::CapacityExhausted => FailureDisposition::Retryable,
        crate::graph::PipeError::InvalidCapacity
        | crate::graph::PipeError::Contract(_)
        | crate::graph::PipeError::Closed
        | crate::graph::PipeError::ReceiverTaken
        | crate::graph::PipeError::Lagged { .. }
        | crate::graph::PipeError::PositionUnavailable { .. }
        | crate::graph::PipeError::AcceptanceUnknown { .. }
        | crate::graph::PipeError::AcknowledgementUnknown { .. } => FailureDisposition::Terminal,
    }
}

#[derive(Debug, Clone)]
pub struct ComponentFailure {
    pub phase: FailurePhase,
    pub disposition: FailureDisposition,
    pub cause: Arc<GraphError>,
    pub timestamp: DateTime<Utc>,
}

impl PartialEq for ComponentFailure {
    fn eq(&self, other: &Self) -> bool {
        self.phase == other.phase
            && self.disposition == other.disposition
            && self.timestamp == other.timestamp
            && Arc::ptr_eq(&self.cause, &other.cause)
    }
}

impl Eq for ComponentFailure {}

impl ComponentFailure {
    /// Whether an explicit stop acknowledges this failure.
    ///
    /// Activation, processing, and stop failures belong to one run, and the
    /// next start begins a new one. A creation failure is not cleared by a
    /// stop: after a failed creation a stop request is not valid, and the
    /// request there is a retry (`spec/component_state.qnt`). Validation,
    /// binding, removal, and control failures need a specification or
    /// topology change, so stopping cannot resolve them.
    pub(crate) fn cleared_by_stop(&self) -> bool {
        if self.cause.damages_generation() {
            return false;
        }
        matches!(
            self.phase,
            FailurePhase::Activation | FailurePhase::Processing | FailurePhase::Stop
        )
    }
}

/// An unavailable prerequisite, not a processing or configuration failure.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DependencyWait {
    ComponentName {
        name: crate::graph::ComponentName,
    },
    Component {
        id: ComponentId,
    },
    Resource {
        id: ResourceId,
    },
    Factory {
        implementation: crate::graph::ImplementationIdentity,
    },
    Connection {
        endpoint: crate::graph::Endpoint,
    },
    Stream {
        endpoint: crate::graph::Endpoint,
    },
}

impl std::fmt::Display for DependencyWait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ComponentName { name } => write!(f, "component named '{name}'"),
            Self::Component { id } => write!(f, "component '{id}'"),
            Self::Resource { id } => write!(f, "resource '{id}'"),
            Self::Factory { implementation } => {
                write!(
                    f,
                    "factory '{}' version '{}'",
                    implementation.name, implementation.version
                )
            }
            Self::Connection { endpoint } => write!(
                f,
                "connection for '{}:{}'",
                endpoint.component, endpoint.port
            ),
            Self::Stream { endpoint } => write!(
                f,
                "output stream for '{}:{}'",
                endpoint.component, endpoint.port
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedComponent {
    pub generation: ComponentGeneration,
    pub operation: OperationEpoch,
    /// Last operation that changed the lifetime of the component's readers.
    /// Resuming processing after binding an additional subscriber does not.
    pub read_epoch: OperationEpoch,
    pub revision: GraphRevision,
    pub realization: RealizationState,
    pub lifecycle: ComponentLifecycle,
    pub health: ComponentHealth,
    pub failure: Option<ComponentFailure>,
    pub waiting_for: Vec<DependencyWait>,
    /// The graph holds the build of the object until a part in
    /// `waiting_for` arrives. Read it through [`Self::build_deferred`] and
    /// [`Self::build_queued`].
    pub(crate) deferred: bool,
    pub exhausted: bool,
    /// A successful start has completed in this construction generation.
    pub started: bool,
    /// Distinguishes initial creation from an explicitly requested lifecycle.
    pub lifecycle_requested: bool,
    /// Reaction inputs this construction generation skipped after a permanent
    /// delivery failure under `PermanentFailurePolicy::Skip`.
    pub skipped_inputs: u64,
    /// How many times the graph has tried the component again by itself
    /// since the last start, stop or retry request for it (`retries` in
    /// `spec/component_state.qnt`). At the graph's retry limit the graph
    /// leaves the component failed until a request. The count also starts
    /// again at a failure that comes long enough after the last retry.
    pub retries: u32,
    pub transition_time: DateTime<Utc>,
}

impl ObservedComponent {
    /// Whether an unchanged reconciliation retries the component: a
    /// retryable failure it does not recover from in place (a running
    /// reaction retrying a delivery does).
    pub(crate) fn retried_by_reconciliation(&self) -> bool {
        self.failure.as_ref().is_some_and(|failure| {
            failure.disposition == FailureDisposition::Retryable
                && !(failure.phase == FailurePhase::Processing
                    && self.lifecycle == ComponentLifecycle::Running)
        })
    }

    /// Whether the component has no object and the graph holds its build
    /// until a part it waits for ([`Self::waiting_for`]) arrives: the
    /// component is `Pending` and nothing happens until the graph changes.
    pub fn build_deferred(&self) -> bool {
        self.realization == RealizationState::Pending && self.deferred
    }

    /// Whether the component has no object and its build is queued: the
    /// graph builds it without a change from outside, for example once the
    /// producers that the same change adds are built.
    pub fn build_queued(&self) -> bool {
        self.realization == RealizationState::Pending && !self.deferred
    }

    /// Whether the object of this built component did not take an accepted
    /// update of its configuration (a failure of the phase `Creation` on a
    /// component that is built). The graph does not start that object again
    /// and nothing is left to apply to it: a replacement, a new definition
    /// or, for a failure that can pass, a retry builds the component anew
    /// from the accepted configuration.
    pub(crate) fn update_failed(&self) -> bool {
        self.realization == RealizationState::Created
            && self
                .failure
                .as_ref()
                .is_some_and(|failure| failure.phase == FailurePhase::Creation)
    }

    pub fn waiting_reason(&self) -> Option<String> {
        if self.waiting_for.is_empty() {
            None
        } else {
            Some(format!(
                "Waiting for {}",
                self.waiting_for
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
    }

    /// Records that the component stopped successfully.
    ///
    /// `Stopped` is an explicit stop, which acknowledges any failure that
    /// [`ComponentFailure::cleared_by_stop`]; the component events keep its
    /// details. `Failed` records a stop propagated from a failed dependency
    /// and supersedes only an earlier stop failure. Other failures stay
    /// visible until the component next starts.
    pub(crate) fn record_stopped(&mut self, lifecycle: ComponentLifecycle) {
        let damaged = self
            .failure
            .as_ref()
            .is_some_and(|failure| failure.cause.damages_generation());
        self.lifecycle = if damaged {
            ComponentLifecycle::Failed
        } else {
            lifecycle
        };
        if self.realization == RealizationState::Created {
            self.waiting_for.clear();
        }
        if self.failure.as_ref().is_some_and(|failure| {
            !damaged
                && (failure.phase == FailurePhase::Stop
                    || (lifecycle == ComponentLifecycle::Stopped && failure.cleared_by_stop()))
        }) {
            self.failure = None;
        }
        self.transition_time = Utc::now();
    }

    /// Acknowledges the failure of a component that has nothing left to stop.
    ///
    /// An explicit stop of a component whose start or processing failed
    /// finds it already inactive, but must still leave it stopped. A creation
    /// failure is not acknowledged: it stays on record until the creation is
    /// retried.
    /// Returns whether a failure was acknowledged.
    pub(crate) fn acknowledge_stopped(&mut self) -> bool {
        if !self
            .failure
            .as_ref()
            .is_some_and(ComponentFailure::cleared_by_stop)
        {
            return false;
        }
        self.record_stopped(ComponentLifecycle::Stopped);
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedRelationship {
    pub binding: BindingState,
    pub availability: DataAvailability,
    pub generation: u64,
    pub revision: GraphRevision,
    pub failure: Option<ComponentFailure>,
    pub transition_time: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationSummary {
    Completed,
    CompletedWithFailures,
}

#[derive(Debug, Clone)]
pub enum CreationOutcome {
    Created,
    CreationFailed(ComponentFailure),
    Blocked {
        dependencies: Vec<ComponentId>,
        resources: Vec<ResourceId>,
    },
    NotAttempted,
}

#[derive(Debug, Clone)]
pub struct DeploymentReport {
    pub revision: GraphRevision,
    pub summary: OperationSummary,
    pub components: im::OrdMap<ComponentId, CreationOutcome>,
    pub resources: im::OrdMap<ResourceId, ResourceRealization>,
}

#[derive(Debug, Clone)]
pub enum StartOutcome {
    Started,
    StartFailed(ComponentFailure),
    AlreadyRunning,
    NotCreated,
    NotRequested,
    Blocked { dependencies: Vec<ComponentId> },
}

#[derive(Debug, Clone)]
pub struct StartReport {
    pub revision: GraphRevision,
    pub summary: OperationSummary,
    pub components: BTreeMap<ComponentId, StartOutcome>,
}

#[derive(Debug, Clone)]
pub enum StopOutcome {
    Stopped,
    AlreadyStopped,
    NotCreated,
    StopFailed(ComponentFailure),
}

#[derive(Debug, Clone)]
pub struct StopReport {
    pub revision: GraphRevision,
    pub summary: OperationSummary,
    pub components: BTreeMap<ComponentId, StopOutcome>,
}

/// A forced interruption is separate from its subsequent cleanup. Completed
/// cleanup is not proof that the interrupted work rolled back.
#[derive(Debug, Clone)]
pub struct ForceCancellationReport {
    pub revision: GraphRevision,
    pub summary: OperationSummary,
    pub interrupted: BTreeMap<ComponentId, ComponentFailure>,
    pub cleanup: StopReport,
}

#[derive(Debug, thiserror::Error)]
#[error("force cancellation requires the complete actual resource domain; requested {requested:?}, required {required:?}")]
pub struct ForceCancellationScopeError {
    pub requested: BTreeSet<ComponentId>,
    pub required: BTreeSet<ComponentId>,
}

#[derive(Debug, thiserror::Error)]
#[error("force cancellation cannot prove resource {resource} is safe while construction or cleanup is incomplete")]
pub(crate) struct ForceCancellationResourceUnavailable {
    pub resource: ResourceId,
}

/// A lifecycle request completed with unsuccessful members. The complete report
/// retains every member's outcome; the source chain follows its first failure.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum LifecycleReportError {
    Start(StartReport),
    Stop(StopReport),
    Reconciliation(crate::graph::ReconciliationReport),
}

impl std::fmt::Display for LifecycleReportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Start(report) => write!(f, "activation failed: {:?}", report.components),
            Self::Stop(report) => write!(f, "stop failed: {:?}", report.components),
            Self::Reconciliation(report) => write!(
                f,
                "one or more components failed (committed={}, revision={:?}); inspect graph observations",
                report.committed, report.revision,
            ),
        }
    }
}

impl std::error::Error for LifecycleReportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        let failure = match self {
            Self::Start(report) => report
                .components
                .values()
                .find_map(|outcome| match outcome {
                    StartOutcome::StartFailed(failure) => Some(failure),
                    _ => None,
                }),
            Self::Stop(report) => report
                .components
                .values()
                .find_map(|outcome| match outcome {
                    StopOutcome::StopFailed(failure) => Some(failure),
                    _ => None,
                }),
            Self::Reconciliation(report) => report
                .failures
                .first()
                .or_else(|| {
                    report.creation.values().find_map(|outcome| match outcome {
                        CreationOutcome::CreationFailed(failure) => Some(failure),
                        _ => None,
                    })
                })
                .or_else(|| {
                    report.startup.as_ref().and_then(|startup| {
                        startup
                            .components
                            .values()
                            .find_map(|outcome| match outcome {
                                StartOutcome::StartFailed(failure) => Some(failure),
                                _ => None,
                            })
                    })
                }),
        };
        failure.map(|failure| failure.cause.as_ref() as &(dyn std::error::Error + 'static))
    }
}

#[derive(Debug, Clone)]
pub struct ObservedGraph {
    pub revision: GraphRevision,
    pub run_epoch: u64,
    pub components: im::OrdMap<ComponentId, ObservedComponent>,
    pub relationships: im::OrdMap<EdgeDefinition, ObservedRelationship>,
    pub resources: im::OrdMap<ResourceId, ObservedResource>,
    pub deployment: Option<Arc<DeploymentReport>>,
    pub startup: Option<Arc<StartReport>>,
    /// The graph's limit of its own retries of one component
    /// (`GraphBuilder::retry_limit`; `RETRY_LIMIT` in
    /// `spec/component_state.qnt`), read with
    /// [`ObservedComponent::retries`].
    pub retry_limit: u32,
}

// Sentinels bracket a producer's entire key prefix, including every port.
struct RelationshipProducer<'a>(&'a ComponentId, bool);

impl equivalent::Equivalent<EdgeDefinition> for RelationshipProducer<'_> {
    fn equivalent(&self, _: &EdgeDefinition) -> bool {
        false
    }
}

impl equivalent::Comparable<EdgeDefinition> for RelationshipProducer<'_> {
    fn compare(&self, edge: &EdgeDefinition) -> std::cmp::Ordering {
        self.0.cmp(&edge.from.component).then(if self.1 {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Less
        })
    }
}

impl ObservedGraph {
    /// Whether the graph tries `component` again by itself: its failure can
    /// pass and the graph's own retries of it are not used up
    /// (`spec/component_state.qnt`, `RETRY_LIMIT`). The controller retries
    /// only such a component when it reconciles without a request.
    pub(crate) fn retries_by_itself(&self, component: &ObservedComponent) -> bool {
        component.retried_by_reconciliation() && component.retries < self.retry_limit
    }

    /// Whether a retry of the graph's own is still to come for `component`
    /// (`canCreateAgain` and `canRetryStart` in `spec/component_state.qnt`):
    /// it rests in `CreationFailed`, or in `Failed` with an object that is
    /// not damaged, and [`Self::retries_by_itself`] holds. While one is to
    /// come the graph is Changing, and the management driver makes it.
    pub(crate) fn own_retry_due(&self, component: &ObservedComponent) -> bool {
        match component.state() {
            LifecycleState::CreationFailed => self.retries_by_itself(component),
            LifecycleState::Failed => {
                !component
                    .failure
                    .as_ref()
                    .is_some_and(|failure| failure.cause.damages_generation())
                    && self.retries_by_itself(component)
            }
            _ => false,
        }
    }

    pub(crate) fn outgoing_relationships(
        &self,
        component: &ComponentId,
    ) -> impl Iterator<Item = (&EdgeDefinition, &ObservedRelationship)> {
        self.relationships.range((
            std::ops::Bound::Excluded(RelationshipProducer(component, false)),
            std::ops::Bound::Excluded(RelationshipProducer(component, true)),
        ))
    }

    /// Whether the connection `definition`, while it is not bound, holds
    /// the start of its producer. A subscriber is not a dependency of its
    /// producer (`lib/spec/component_state.qnt`, "Dependencies";
    /// `lib/spec/data_flow.qnt`, F6): the producer waits only for a
    /// connection the graph is about to make by itself, to a subscriber that
    /// is built or being built and has no failure, so that the subscriber
    /// loses nothing of the producer's first run. A subscriber that is not in
    /// the graph, or whose build waits for a part or failed, holds nothing:
    /// it connects and takes its starting state when it is built
    /// (`lib/spec/starting_state.qnt`). A connection whose own creation
    /// failed still holds both its ends, as before.
    pub(crate) fn subscriber_holds_producer(&self, definition: &EdgeDefinition) -> bool {
        self.relationships
            .get(definition)
            .is_some_and(|relationship| relationship.failure.is_some())
            || self
                .components
                .get(&definition.to.component)
                .is_some_and(|subscriber| {
                    subscriber.failure.is_none()
                        && (matches!(
                            subscriber.realization,
                            RealizationState::Created
                                | RealizationState::Blocked
                                | RealizationState::Creating
                        ) || subscriber.build_queued())
                })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ResourceRealization {
    Pending,
    Created,
    CleanupRequired,
    Released,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedResource {
    pub realization: ResourceRealization,
    pub revision: GraphRevision,
    pub generation: u64,
    pub transition_time: DateTime<Utc>,
    pub failure: Option<ComponentFailure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ActivationCoupling {
    Independent,
    RequiresRunning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalPolicy {
    Reject,
    Cascade,
    Orphan,
    Drain,
}

/// Maximum transient suffix retained for one volatile subscriber while it subscribes.
///
/// A suffix that exceeds a limit before the subscriber's starting-state cut
/// fails that start with a retryable gap; the next start drops what was held
/// and reads a new starting state, so the subscriber never sees a partial one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapWindowLimits {
    pub max_envelopes: std::num::NonZeroUsize,
    pub max_bytes: std::num::NonZeroUsize,
}

impl Default for BootstrapWindowLimits {
    fn default() -> Self {
        Self {
            max_envelopes: const { std::num::NonZeroUsize::new(1024).expect("nonzero envelope limit") },
            max_bytes: const {
                std::num::NonZeroUsize::new(16 * 1024 * 1024).expect("nonzero byte limit")
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RelationshipPolicy {
    /// Request current state before live delivery. If omitted, the receiving
    /// component's configured initialization policy applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_state: Option<bool>,
    /// Transport for a materialized baseline. Never changes the live pipe or
    /// the subscriber's completion boundary.
    #[serde(default)]
    pub state_transfer: crate::graph::StateTransfer,
    #[serde(default)]
    pub bootstrap_window: BootstrapWindowLimits,
    pub required_for_creation: bool,
    pub required_for_binding: bool,
    pub dynamically_replaceable: bool,
    #[serde(default)]
    pub rebind_on_subscriber_replace: bool,
    pub activation: ActivationCoupling,
    pub propagate_failure: bool,
    /// Stop the graph-owned producer if this subscriber fails, for example to
    /// release an isolated subscription to a shared, borrowed producer.
    #[serde(default)]
    pub fence_producer_on_failure: bool,
    pub orphan_permitted: bool,
}

impl Default for RelationshipPolicy {
    fn default() -> Self {
        Self {
            initial_state: None,
            state_transfer: crate::graph::StateTransfer::Stream,
            bootstrap_window: BootstrapWindowLimits::default(),
            required_for_creation: false,
            required_for_binding: true,
            dynamically_replaceable: true,
            rebind_on_subscriber_replace: false,
            activation: ActivationCoupling::Independent,
            propagate_failure: false,
            fence_producer_on_failure: false,
            orphan_permitted: false,
        }
    }
}

impl RelationshipPolicy {
    /// Follow future changes without requesting the producer's current state.
    pub fn live_only() -> Self {
        Self {
            initial_state: Some(false),
            ..Self::default()
        }
    }

    pub(crate) fn query_input(initial_state: bool) -> Self {
        Self {
            initial_state: Some(initial_state),
            activation: if initial_state {
                ActivationCoupling::RequiresRunning
            } else {
                ActivationCoupling::Independent
            },
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LifecyclePolicy {
    pub auto_start: bool,
}

impl Default for LifecyclePolicy {
    fn default() -> Self {
        Self { auto_start: true }
    }
}

#[derive(Debug, Clone)]
pub struct HealthObservation {
    pub component: ComponentId,
    pub generation: ComponentGeneration,
    pub operation: OperationEpoch,
    pub health: ComponentHealth,
}

#[derive(Debug, Clone)]
pub enum GraphSelection {
    Exact(Vec<ComponentId>),
    Dependencies(Vec<ComponentId>),
    Dependents(Vec<ComponentId>),
    All,
}

mod model;
#[cfg(any(test, feature = "test-support"))]
pub(in crate::graph) use model::record_published;
pub use model::{LifecycleHook, LifecycleState};

#[cfg(test)]
mod tests;
