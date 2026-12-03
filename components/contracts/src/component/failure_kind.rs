// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One failure taxonomy for components, carried across the plugin ABI.
//!
//! Lifecycle failures ([`crate::component::lifecycle::LifecycleError`]), reaction
//! deliveries ([`crate::DeliveryFailure`]), source failures
//! ([`crate::SourceFailure`]) and transport errors are views of the same
//! seven kinds, so a host classifies a failure by its kind instead of its
//! message text.

use std::fmt;

use serde::{Deserialize, Serialize};

/// What kind of failure an error is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureKind {
    /// A later attempt on the same owner may succeed: a lost connection, a
    /// timeout, contention or a busy destination.
    Transient,
    /// Retrying cannot succeed for this input or activation.
    Permanent,
    /// The component's configuration is invalid or does not fit the external
    /// system; an operator must change it.
    Configuration,
    /// Credentials are missing, refused or expired.
    Authentication,
    /// Retained state no longer matches its source or configuration and must
    /// be reset (rebuilt from a new bootstrap) or explicitly recovered before
    /// the component can continue, for example a changed source schema, a
    /// purged change position or a changed query configuration.
    ResetRequired,
    /// The component, or the external system, does not support the
    /// operation or configuration. Never treated as success.
    Unsupported,
    /// The operation was cancelled; the owner is retained.
    Cancelled,
}

impl FailureKind {
    /// Returns whether the host may retry the operation on the same owner.
    pub fn is_retryable(self) -> bool {
        matches!(self, Self::Transient | Self::Cancelled)
    }

    /// Returns the kind's name, as it is serialized.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transient => "transient",
            Self::Permanent => "permanent",
            Self::Configuration => "configuration",
            Self::Authentication => "authentication",
            Self::ResetRequired => "resetRequired",
            Self::Unsupported => "unsupported",
            Self::Cancelled => "cancelled",
        }
    }
}

impl fmt::Display for FailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A failure with an explicit [`FailureKind`] that keeps its source chain.
/// It displays as its source. A host restores a plugin failure's kind as
/// this cause, so callers find it with `downcast_ref` whatever the plugin's
/// own error types were.
pub struct ClassifiedError {
    kind: FailureKind,
    source: anyhow::Error,
}

impl ClassifiedError {
    /// Returns an error of an explicit kind.
    pub fn new(kind: FailureKind, source: impl Into<anyhow::Error>) -> Self {
        Self {
            kind,
            source: source.into(),
        }
    }

    /// Returns the failure kind.
    pub fn kind(&self) -> FailureKind {
        self.kind
    }

    /// Returns the underlying error chain.
    pub fn source_error(&self) -> &anyhow::Error {
        &self.source
    }
}

impl fmt::Debug for ClassifiedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClassifiedError")
            .field("kind", &self.kind)
            .field("source", &self.source)
            .finish()
    }
}

impl fmt::Display for ClassifiedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.source, f)
    }
}

impl std::error::Error for ClassifiedError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// Bounds chain walks so a pathological error cannot loop forever.
const CHAIN_LIMIT: usize = 64;

/// Classifies an error chain; `None` means unclassified, which callers
/// treat as permanent.
///
/// The first explicit kind in the chain wins: a [`ClassifiedError`] or
/// [`LifecycleError`](crate::component::lifecycle::LifecycleError); an
/// [`Interrupted`](crate::component::lifecycle::Interrupted) operation (cancelled, or
/// transient after its deadline); a worker still owned after its stop timed
/// out (transient); a [`SourceFailure`](crate::SourceFailure); a
/// [`DeliveryFailure`](crate::DeliveryFailure); a query recovery refusal
/// that needs a reset. Next comes a [`SourceFailure`](crate::SourceFailure)
/// attached as context ([`crate::source_failure`]). Without one, a transport
/// failure ([`crate::is_transport_failure`]) is transient.
pub fn failure_kind(error: &anyhow::Error) -> Option<FailureKind> {
    error
        .chain()
        .take(CHAIN_LIMIT)
        .find_map(cause_kind)
        .or_else(|| crate::source_failure(error).map(crate::SourceFailure::kind))
        .or_else(|| crate::is_transport_failure(error).then_some(FailureKind::Transient))
}

/// Returns the explicit kind of one cause of an error chain (see [`failure_kind`]).
pub fn cause_kind(cause: &(dyn std::error::Error + 'static)) -> Option<FailureKind> {
    use crate::component::lifecycle::{Interrupted, LifecycleError};
    if let Some(error) = cause.downcast_ref::<ClassifiedError>() {
        Some(error.kind())
    } else if let Some(error) = cause.downcast_ref::<LifecycleError>() {
        Some(error.kind())
    } else if let Some(interrupted) = cause.downcast_ref::<Interrupted>() {
        Some(interrupted.kind())
    } else if let Some(crate::runtime::workers::WorkerCleanupError::TimedOut { .. }) =
        cause.downcast_ref()
    {
        Some(FailureKind::Transient)
    } else if let Some(failure) = cause.downcast_ref::<crate::SourceFailure>() {
        Some(failure.kind())
    } else if let Some(failure) = cause.downcast_ref::<crate::DeliveryFailure>() {
        Some(failure.class().kind())
    } else if let Some(error) = cause.downcast_ref::<crate::QueryRecoveryError>() {
        error.kind()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        component::lifecycle::LifecycleError, DeliveryFailure, DeliveryFailureClass, SourceFailure,
    };

    #[test]
    fn typed_causes_classify_by_kind_not_message() {
        let cases: [(anyhow::Error, FailureKind); 8] = [
            (
                SourceFailure::SchemaChanged("t".into()).into(),
                FailureKind::ResetRequired,
            ),
            (
                SourceFailure::PositionUnavailable("lsn".into()).into(),
                FailureKind::ResetRequired,
            ),
            (
                SourceFailure::Unsupported("wal_level".into()).into(),
                FailureKind::Unsupported,
            ),
            (
                SourceFailure::StateInUse("slot".into()).into(),
                FailureKind::Permanent,
            ),
            (
                DeliveryFailure::permanent(anyhow::anyhow!("rejected")).into(),
                FailureKind::Permanent,
            ),
            (
                LifecycleError::new(FailureKind::Authentication, anyhow::anyhow!("denied")).into(),
                FailureKind::Authentication,
            ),
            (
                std::io::Error::from(std::io::ErrorKind::ConnectionRefused).into(),
                FailureKind::Transient,
            ),
            (
                crate::QueryRecoveryError::ConfigurationChanged.into(),
                FailureKind::ResetRequired,
            ),
        ];
        for (error, kind) in cases {
            let error = error.context("outer");
            assert_eq!(failure_kind(&error), Some(kind), "{error:#}");
        }
        assert_eq!(failure_kind(&anyhow::anyhow!("already exists")), None);
        let classified = ClassifiedError::new(
            FailureKind::Configuration,
            DeliveryFailure::new(
                DeliveryFailureClass::Transient {
                    retry_after_ms: None,
                },
                anyhow::anyhow!("inner"),
            ),
        );
        assert_eq!(classified.to_string(), "transient delivery failure");
        assert_eq!(
            failure_kind(&anyhow::Error::new(classified)),
            Some(FailureKind::Configuration),
            "the outermost explicit kind wins"
        );
    }

    #[test]
    fn serialized_kinds_are_camel_case() {
        assert_eq!(
            serde_json::to_value(FailureKind::ResetRequired).unwrap(),
            serde_json::json!("resetRequired")
        );
        assert_eq!(FailureKind::ResetRequired.to_string(), "resetRequired");
        assert!(FailureKind::Transient.is_retryable());
        assert!(FailureKind::Cancelled.is_retryable());
        assert!(!FailureKind::ResetRequired.is_retryable());
    }
}
