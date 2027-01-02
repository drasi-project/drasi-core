// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle and management vocabulary shared by DrasiLib's internal component
//! trait and the plugin SDK. Each side defines its own hook contexts
//! around the common [`OperationScope`].

use std::{fmt, sync::Arc};

use serde::{Deserialize, Serialize};
pub use tokio_util::sync::CancellationToken;

use crate::{
    failure_kind, ComponentUpdateData, ComponentUpdateMode, ComponentUpdatePlan, FailureKind,
};

/// How Stop settles the current activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StopMode {
    /// Complete in-flight work, then join workers. Used for shutdown and
    /// Stop-boundary updates.
    Drain,
    /// Cancel promptly, then join workers. Used for failure recovery, for
    /// forced retirement, and for a change that says that it stops at once.
    Abort,
}

/// Why an object is being retired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DisposeReason {
    /// Host or graph shutdown; state is always preserved.
    Shutdown,
    /// Permanent removal of the component.
    Removal,
    /// A new object replaces this one under an accepted update. With
    /// [`StateIntent::Erase`] it is a reset of a kind that cannot rebuild its
    /// state: the component's own state goes, and what the graph keeps for
    /// it (input positions, output numbering, source progress) stays.
    Replacement,
    /// Initialization failed or was interrupted; state is always preserved.
    InitializationFailure,
}

/// Whether Dispose keeps or erases state owned by this component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StateIntent {
    /// Keep owned state for a later object.
    Preserve,
    /// Erase state owned by this component. Never authorizes erasing borrowed,
    /// shared or another generation's state.
    Erase,
}

impl DisposeReason {
    /// Rejects reason and intent combinations that the contract forbids.
    pub fn validate(self, intent: StateIntent) -> Result<(), LifecycleError> {
        match (self, intent) {
            (Self::Shutdown | Self::InitializationFailure, StateIntent::Erase) => {
                Err(LifecycleError::terminal(anyhow::anyhow!(
                    "dispose reason {self:?} must preserve state"
                )))
            }
            _ => Ok(()),
        }
    }
}

/// A classified lifecycle failure that keeps its source chain.
///
/// An `anyhow::Error` converts with the kind [`failure_kind`] gives it, and
/// [`FailureKind::Permanent`] when that finds none, so `?` applies the one
/// classification rule in every hook body. The host retries a transient or
/// cancelled failure on the same owner.
pub struct LifecycleError {
    kind: FailureKind,
    source: anyhow::Error,
}

/// Result of a lifecycle hook.
pub type LifecycleResult<T = ()> = Result<T, LifecycleError>;

impl LifecycleError {
    /// Returns a failure with an explicit kind.
    pub fn new(kind: FailureKind, source: impl Into<anyhow::Error>) -> Self {
        Self {
            kind,
            source: source.into(),
        }
    }

    /// Returns a failure the host may retry on the same owner.
    pub fn retryable(source: impl Into<anyhow::Error>) -> Self {
        Self::new(FailureKind::Transient, source)
    }

    /// Returns a failure that is not retried automatically.
    pub fn terminal(source: impl Into<anyhow::Error>) -> Self {
        Self::new(FailureKind::Permanent, source)
    }

    /// Returns an unsupported failure: the component does not support this
    /// operation.
    pub fn unsupported(reason: impl fmt::Display) -> Self {
        Self::new(
            FailureKind::Unsupported,
            anyhow::anyhow!("unsupported: {reason}"),
        )
    }

    /// Returns a cancelled failure: the operation observed cancellation
    /// before completing.
    pub fn cancelled() -> Self {
        Self::new(
            FailureKind::Cancelled,
            anyhow::anyhow!("lifecycle operation was cancelled"),
        )
    }

    /// Returns the failure kind.
    pub fn kind(&self) -> FailureKind {
        self.kind
    }

    /// Returns whether the failure kind is retried on the same owner (transient or
    /// cancelled).
    pub fn is_retryable(&self) -> bool {
        self.kind.is_retryable()
    }

    /// Returns the underlying error chain.
    pub fn source_error(&self) -> &anyhow::Error {
        &self.source
    }

    /// Returns the underlying error chain, consuming the error.
    pub fn into_source(self) -> anyhow::Error {
        self.source
    }
}

impl From<anyhow::Error> for LifecycleError {
    fn from(source: anyhow::Error) -> Self {
        let kind = failure_kind(&source).unwrap_or(FailureKind::Permanent);
        Self::new(kind, source)
    }
}

impl fmt::Debug for LifecycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LifecycleError")
            .field("kind", &self.kind)
            .field("source", &self.source)
            .finish()
    }
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.source, f)
    }
}

impl std::error::Error for LifecycleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// Why an operation stopped before its work finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Interrupted {
    /// The operation's cancellation was signalled.
    #[error("the lifecycle operation was cancelled")]
    Cancelled,
    /// The operation's deadline passed.
    #[error("the lifecycle deadline expired")]
    DeadlineExpired,
}

impl Interrupted {
    /// [`FailureKind::Cancelled`], or [`FailureKind::Transient`] after the
    /// deadline.
    pub fn kind(self) -> FailureKind {
        match self {
            Self::Cancelled => FailureKind::Cancelled,
            Self::DeadlineExpired => FailureKind::Transient,
        }
    }
}

impl From<Interrupted> for LifecycleError {
    fn from(interrupted: Interrupted) -> Self {
        Self::new(interrupted.kind(), interrupted)
    }
}

/// Runs `work` until it completes, `cancellation` is signalled or
/// `deadline` passes. Work never starts once cancelled or past the
/// deadline; while it runs, cancellation is observed first and work that is
/// ready when the deadline passes completes.
/// An interrupted `work` is dropped, which releases what it owns, and the
/// result is [`Interrupted`] converted into `E`. Prefer
/// [`OperationScope::run`] inside a lifecycle hook.
pub async fn run_within<T, E: From<Interrupted>>(
    cancellation: Option<&CancellationToken>,
    deadline: Option<tokio::time::Instant>,
    work: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(Interrupted::Cancelled.into());
    }
    if deadline.is_some_and(|deadline| deadline <= tokio::time::Instant::now()) {
        return Err(Interrupted::DeadlineExpired.into());
    }
    let cancelled = async {
        match cancellation {
            Some(cancellation) => cancellation.cancelled().await,
            None => std::future::pending().await,
        }
    };
    let expired = async {
        match deadline {
            Some(deadline) => tokio::time::sleep_until(deadline).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        biased;
        _ = cancelled => Err(Interrupted::Cancelled.into()),
        result = work => result,
        _ = expired => Err(Interrupted::DeadlineExpired.into()),
    }
}

/// Returns the result of a hook that has no work for this component.
pub fn nothing_to_do() -> LifecycleResult {
    Ok(())
}

/// Returns the result of a hook the component does not support; never a
/// silent no-op.
pub fn unsupported(reason: impl fmt::Display) -> LifecycleResult {
    Err(LifecycleError::unsupported(reason))
}

/// Identity, deadline and cancellation shared by every hook context.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct OperationScope {
    operation_id: Arc<str>,
    component_id: Arc<str>,
    generation: u64,
    deadline: Option<tokio::time::Instant>,
    cancellation: CancellationToken,
}

impl OperationScope {
    /// Returns the scope of one lifecycle operation.
    pub fn new(
        operation_id: impl Into<Arc<str>>,
        component_id: impl Into<Arc<str>>,
        generation: u64,
        deadline: Option<tokio::time::Instant>,
        cancellation: CancellationToken,
    ) -> Self {
        Self {
            operation_id: operation_id.into(),
            component_id: component_id.into(),
            generation,
            deadline,
            cancellation,
        }
    }

    /// Returns the operation's identifier, stable for retries of the same operation.
    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    /// Returns the component the operation acts on.
    pub fn component_id(&self) -> &str {
        &self.component_id
    }

    /// Returns the host's construction generation for this object.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns when the host stops waiting. Expiry is neither completion nor rollback.
    pub fn deadline(&self) -> Option<tokio::time::Instant> {
        self.deadline
    }

    /// Returns the time left before the deadline, if any.
    pub fn remaining(&self) -> Option<std::time::Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(tokio::time::Instant::now()))
    }

    /// Returns the token signalled before the host stops waiting for or drops the hook future.
    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    /// Returns whether cancellation has been signalled.
    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    /// Runs `work` until it completes, the scope is cancelled or its
    /// deadline passes (see [`run_within`]). Cancellation fails with a
    /// cancelled [`LifecycleError`] and an expired deadline with a retryable
    /// one, through [`Interrupted`].
    pub async fn run<T, E: From<Interrupted>>(
        &self,
        work: impl std::future::Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        run_within(Some(&self.cancellation), self.deadline, work).await
    }
}

/// The boundary a retained or replacement update needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdateBoundary {
    /// Apply to the same object inside a completed Pause.
    Pause,
    /// Apply to the same object after Stop, then restart as required.
    Stop,
    /// Dispose the old object and construct a new one.
    Replace,
}

impl From<ComponentUpdateMode> for UpdateBoundary {
    fn from(mode: ComponentUpdateMode) -> Self {
        match mode {
            ComponentUpdateMode::InPlace => Self::Pause,
            ComponentUpdateMode::Restart => Self::Stop,
            ComponentUpdateMode::Recreate => Self::Replace,
        }
    }
}

impl From<UpdateBoundary> for ComponentUpdateMode {
    fn from(boundary: UpdateBoundary) -> Self {
        match boundary {
            UpdateBoundary::Pause => Self::InPlace,
            UpdateBoundary::Stop => Self::Restart,
            UpdateBoundary::Replace => Self::Recreate,
        }
    }
}

/// A side-effect-free answer to a proposed configuration change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "outcome", deny_unknown_fields)]
pub enum Assessment {
    /// The change cannot be applied by this component.
    Unsupported {
        /// Why the change cannot be applied.
        reason: String,
    },
    /// The change is supported at `boundary` with the given data policy.
    Supported {
        /// The boundary at which the change is applied.
        boundary: UpdateBoundary,
        /// What happens to the component's data.
        data: ComponentUpdateData,
        /// Names the live facts the assessment relied on; re-checked at execution.
        #[serde(rename = "liveFacts", default, skip_serializing_if = "Option::is_none")]
        live_facts: Option<String>,
    },
}

impl Assessment {
    /// Returns a supported assessment that relied on no live facts.
    pub fn supported(boundary: UpdateBoundary, data: ComponentUpdateData) -> Self {
        Self::Supported {
            boundary,
            data,
            live_facts: None,
        }
    }

    /// Returns an unsupported assessment with a reason.
    pub fn unsupported(reason: impl fmt::Display) -> Self {
        Self::Unsupported {
            reason: reason.to_string(),
        }
    }

    /// Returns the equivalent stored update plan, when supported.
    pub fn plan(&self) -> Option<ComponentUpdatePlan> {
        match self {
            Self::Supported { boundary, data, .. } => Some(ComponentUpdatePlan {
                mode: (*boundary).into(),
                data: *data,
            }),
            Self::Unsupported { .. } => None,
        }
    }

    /// Returns whether this is the supported, data-preserving plan at `boundary`.
    pub fn preserves_at(&self, boundary: UpdateBoundary) -> bool {
        matches!(
            self,
            Self::Supported { boundary: supported, data: ComponentUpdateData::Preserve, .. }
                if *supported == boundary
        )
    }

    /// Returns the live facts the assessment relied on, if any.
    pub fn live_facts(&self) -> Option<&str> {
        match self {
            Self::Supported { live_facts, .. } => live_facts.as_deref(),
            Self::Unsupported { .. } => None,
        }
    }
}

impl From<ComponentUpdatePlan> for Assessment {
    fn from(plan: ComponentUpdatePlan) -> Self {
        Self::supported(plan.mode.into(), plan.data)
    }
}

/// Outcome of a failed management `apply`.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    /// Nothing was mutated; the change now needs a different boundary, if any.
    #[error("update refused: {reason}")]
    Refused {
        /// The boundary the change now requires, if any.
        now_requires: Option<UpdateBoundary>,
        /// Why the update was refused.
        reason: String,
    },
    /// The object is unchanged.
    #[error("update failed: {0}")]
    Failed(#[source] anyhow::Error),
    /// The object cannot continue and must be stopped and disposed.
    #[error("update damaged the component: {0}")]
    Damaged(#[source] anyhow::Error),
}

impl From<anyhow::Error> for ApplyError {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error)
    }
}

impl ApplyError {
    /// Returns a refusal that names no boundary the change would need instead.
    pub fn refused(reason: impl fmt::Display) -> Self {
        Self::Refused {
            now_requires: None,
            reason: reason.to_string(),
        }
    }

    /// Returns whether the component cannot continue and must be disposed.
    pub fn damages_object(&self) -> bool {
        matches!(self, Self::Damaged(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(deadline: Option<tokio::time::Instant>) -> OperationScope {
        OperationScope::new(
            "operation",
            "component",
            1,
            deadline,
            CancellationToken::new(),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn run_completes_or_stops_at_cancellation_or_the_deadline() {
        // The copies disagreed: some refused at an expired deadline even
        // when the work was ready, others let the work run past it, and the
        // errors were plain text, lifecycle errors or private types.
        let open = scope(None);
        assert_eq!(
            open.run(async { Ok::<_, LifecycleError>(7) })
                .await
                .unwrap(),
            7
        );

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
        let error = scope(Some(deadline))
            .run(std::future::pending::<Result<(), LifecycleError>>())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), FailureKind::Transient);

        let cancelled = scope(None);
        cancelled.cancellation().cancel();
        let polled = std::sync::atomic::AtomicBool::new(false);
        let error = cancelled
            .run(async {
                polled.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok::<(), anyhow::Error>(())
            })
            .await
            .unwrap_err();
        assert!(
            !polled.load(std::sync::atomic::Ordering::SeqCst),
            "work never starts"
        );
        assert_eq!(failure_kind(&error), Some(FailureKind::Cancelled));
        assert_eq!(
            LifecycleError::from(error.context("start")).kind(),
            FailureKind::Cancelled
        );

        let expired = scope(Some(tokio::time::Instant::now()));
        let error = expired
            .run(async { Ok::<(), anyhow::Error>(()) })
            .await
            .expect_err("work never starts past the deadline");
        assert_eq!(failure_kind(&error), Some(FailureKind::Transient));

        let unbounded = run_within(None, None, async { Ok::<_, Interrupted>(1) }).await;
        assert_eq!(unbounded, Ok(1));
    }

    #[test]
    fn boundaries_map_to_stored_modes() {
        for boundary in [
            UpdateBoundary::Pause,
            UpdateBoundary::Stop,
            UpdateBoundary::Replace,
        ] {
            assert_eq!(
                UpdateBoundary::from(ComponentUpdateMode::from(boundary)),
                boundary
            );
        }
    }

    #[test]
    fn anyhow_errors_are_terminal_and_kinds_survive_wrapping() {
        let error = LifecycleError::from(anyhow::anyhow!("boom"));
        assert_eq!(error.kind(), FailureKind::Permanent);
        let wrapped = anyhow::Error::new(LifecycleError::retryable(anyhow::anyhow!("later")))
            .context("start");
        assert_eq!(failure_kind(&wrapped), Some(FailureKind::Transient));
        assert_eq!(LifecycleError::from(wrapped).kind(), FailureKind::Transient);
    }

    #[test]
    fn a_worker_kept_past_its_stop_deadline_is_retryable() {
        let error = anyhow::Error::new(crate::runtime::workers::WorkerCleanupError::TimedOut {
            timeout: std::time::Duration::from_secs(1),
        })
        .context("stop");
        assert_eq!(LifecycleError::from(error).kind(), FailureKind::Transient);
    }

    #[test]
    fn transport_failures_are_retryable_unless_classified() {
        let refused = || {
            anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionRefused))
                .context("connect")
        };
        assert_eq!(
            LifecycleError::from(refused()).kind(),
            FailureKind::Transient
        );
        assert_eq!(
            LifecycleError::terminal(refused()).kind(),
            FailureKind::Permanent
        );
        assert_eq!(
            LifecycleError::from(anyhow::Error::new(LifecycleError::terminal(refused()))).kind(),
            FailureKind::Permanent
        );
    }

    #[tokio::test]
    async fn an_elapsed_timeout_is_a_retryable_transport_failure() {
        let elapsed = tokio::time::timeout(std::time::Duration::ZERO, std::future::pending::<()>())
            .await
            .unwrap_err();
        let error = anyhow::Error::new(elapsed).context("connection setup timed out");
        assert_eq!(LifecycleError::from(error).kind(), FailureKind::Transient);
    }

    #[test]
    fn source_failures_need_a_reset() {
        let error = anyhow::Error::new(crate::SourceFailure::PositionUnavailable("slot".into()))
            .context("start replication");
        assert_eq!(failure_kind(&error), Some(FailureKind::ResetRequired));
        assert!(!LifecycleError::from(error).is_retryable());
    }

    #[test]
    fn configuration_and_authentication_failures_are_terminal() {
        for error in [
            anyhow::anyhow!("invalid configuration: port must be positive"),
            anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
                .context("login refused"),
            anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::InvalidData))
                .context("certificate refused"),
        ] {
            assert_eq!(failure_kind(&error), None);
            assert_eq!(LifecycleError::from(error).kind(), FailureKind::Permanent);
        }
    }

    #[test]
    fn shutdown_and_initialization_failure_cannot_erase() {
        assert!(DisposeReason::Shutdown
            .validate(StateIntent::Erase)
            .is_err());
        assert!(DisposeReason::InitializationFailure
            .validate(StateIntent::Erase)
            .is_err());
        assert!(DisposeReason::Removal.validate(StateIntent::Erase).is_ok());
        assert!(DisposeReason::Replacement
            .validate(StateIntent::Preserve)
            .is_ok());
    }

    #[test]
    fn assessments_roundtrip() -> anyhow::Result<()> {
        let supported = Assessment::Supported {
            boundary: UpdateBoundary::Pause,
            data: ComponentUpdateData::Preserve,
            live_facts: Some("schema-7".into()),
        };
        let wire = serde_json::to_value(&supported)?;
        assert_eq!(
            wire,
            serde_json::json!({"outcome": "supported", "boundary": "pause", "data": "preserve", "liveFacts": "schema-7"})
        );
        assert_eq!(serde_json::from_value::<Assessment>(wire)?, supported);
        assert_eq!(
            supported.plan(),
            Some(ComponentUpdatePlan {
                mode: ComponentUpdateMode::InPlace,
                data: ComponentUpdateData::Preserve
            })
        );
        assert_eq!(Assessment::unsupported("no").plan(), None);
        assert!(supported.preserves_at(UpdateBoundary::Pause));
        assert!(!supported.preserves_at(UpdateBoundary::Stop));
        assert!(
            !Assessment::supported(UpdateBoundary::Pause, ComponentUpdateData::Reset)
                .preserves_at(UpdateBoundary::Pause)
        );
        assert!(!Assessment::unsupported("no").preserves_at(UpdateBoundary::Pause));
        Ok(())
    }
}
