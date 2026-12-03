// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Typed permanent failures of change-data-capture sources.
//!
//! Each is permanent for the current activation: reconnecting cannot cure it,
//! so retry loops stop on it and the host reports it. A source family wraps
//! its own detail text; hosts and operators classify failures by variant.

use std::fmt;

/// A permanent change-data-capture source failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceFailure {
    /// A selected table, its key, its identity settings or the change feed
    /// configuration changed incompatibly with the committed cursor. Removing
    /// the source with erase and adding it again rebuilds from a new snapshot.
    SchemaChanged(String),
    /// The committed cursor is no longer retained by the database: the change
    /// history was purged, a replication slot or capture instance is gone, or
    /// a log position expired.
    PositionUnavailable(String),
    /// The server or its configuration cannot be used by this source.
    Unsupported(String),
    /// State the source owns (for example a replication slot) is in use by
    /// another connection, so it cannot be removed now.
    StateInUse(String),
}

impl fmt::Display for SourceFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SchemaChanged(detail) => write!(
                f,
                "source schema changed incompatibly ({detail}); remove the source with erase and add it again to rebuild"
            ),
            Self::PositionUnavailable(detail) => write!(
                f,
                "source position is no longer available ({detail}); explicit recovery is required"
            ),
            Self::Unsupported(detail) => write!(f, "unsupported source configuration: {detail}"),
            Self::StateInUse(detail) => write!(f, "source-owned state is in use: {detail}"),
        }
    }
}

impl std::error::Error for SourceFailure {}

impl SourceFailure {
    /// Returns the failure's kind: a changed schema or a lost position needs a reset,
    /// an unusable server or configuration is unsupported, and state in use
    /// is permanent for this activation (an operator releases it). None is
    /// retryable.
    pub fn kind(&self) -> crate::FailureKind {
        match self {
            Self::SchemaChanged(_) | Self::PositionUnavailable(_) => {
                crate::FailureKind::ResetRequired
            }
            Self::Unsupported(_) => crate::FailureKind::Unsupported,
            Self::StateInUse(_) => crate::FailureKind::Permanent,
        }
    }
}

/// Returns whether `error` carries a [`SourceFailure`] (see [`source_failure`]).
pub fn is_permanent_source_failure(error: &anyhow::Error) -> bool {
    source_failure(error).is_some()
}

/// Bounds chain walks so a pathological error cannot loop forever.
const CHAIN_LIMIT: usize = 64;

/// Returns whether `error`'s chain contains a transport failure that a new
/// connection may cure: an I/O error or an elapsed timeout.
///
/// I/O errors that describe the request or the local configuration rather
/// than the connection (`PermissionDenied`, `InvalidInput`, `InvalidData`
/// and `Unsupported`, which include refused TLS certificates) are not
/// transport failures. A [`SourceFailure`] anywhere in the chain is never a
/// transport failure. Each database adds its own server error codes.
pub fn is_transport_failure(error: &anyhow::Error) -> bool {
    !is_permanent_source_failure(error) && error.chain().take(CHAIN_LIMIT).any(is_transport_cause)
}

/// Returns whether one cause of an error chain is a transport failure (see
/// [`is_transport_failure`]).
pub fn is_transport_cause(cause: &(dyn std::error::Error + 'static)) -> bool {
    match cause.downcast_ref::<std::io::Error>() {
        Some(error) => is_transport_io_kind(error.kind()),
        None => cause.is::<tokio::time::error::Elapsed>(),
    }
}

/// Returns whether an I/O error of `kind` is a transport failure (see
/// [`is_transport_failure`]), for drivers that report I/O failures by kind.
pub fn is_transport_io_kind(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind;
    !matches!(
        kind,
        ErrorKind::PermissionDenied
            | ErrorKind::InvalidInput
            | ErrorKind::InvalidData
            | ErrorKind::Unsupported
    )
}

/// Returns the [`SourceFailure`] `error` carries: one attached as context
/// (which keeps the original error as the cause), else the first in its chain.
pub fn source_failure(error: &anyhow::Error) -> Option<&SourceFailure> {
    error.downcast_ref::<SourceFailure>().or_else(|| {
        error
            .chain()
            .find_map(|cause| cause.downcast_ref::<SourceFailure>())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_found_anywhere_in_the_chain() {
        let error =
            anyhow::Error::new(SourceFailure::StateInUse("slot".into())).context("dispose failed");
        assert!(is_permanent_source_failure(&error));
        assert_eq!(
            source_failure(&error),
            Some(&SourceFailure::StateInUse("slot".into()))
        );
        assert!(!is_permanent_source_failure(&anyhow::anyhow!("io")));
    }

    #[test]
    fn a_failure_attached_as_context_keeps_the_original_cause() {
        let error = anyhow::Error::new(std::io::Error::other("server refused"))
            .context(SourceFailure::PositionUnavailable("purged".into()))
            .context("streaming");
        assert_eq!(
            source_failure(&error),
            Some(&SourceFailure::PositionUnavailable("purged".into()))
        );
        assert!(is_permanent_source_failure(&error));
        assert!(!is_transport_failure(&error));
        assert_eq!(
            crate::failure_kind(&error),
            Some(crate::FailureKind::ResetRequired)
        );
        assert!(error.downcast_ref::<std::io::Error>().is_some());
    }

    #[tokio::test]
    async fn transport_failures_are_connection_io_errors_and_timeouts() {
        use std::io::{Error, ErrorKind};
        // PostgreSQL used to accept nine I/O kinds and MySQL any I/O error.
        for kind in [
            ErrorKind::ConnectionRefused,
            ErrorKind::ConnectionReset,
            ErrorKind::BrokenPipe,
            ErrorKind::UnexpectedEof,
            ErrorKind::WriteZero,
            ErrorKind::TimedOut,
            ErrorKind::Other,
        ] {
            let error = anyhow::Error::from(Error::new(kind, "x")).context("replication");
            assert!(is_transport_failure(&error), "{kind:?}");
        }
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::InvalidInput,
            ErrorKind::InvalidData,
            ErrorKind::Unsupported,
        ] {
            assert!(
                !is_transport_failure(&Error::new(kind, "x").into()),
                "{kind:?}"
            );
        }
        let elapsed = tokio::time::timeout(std::time::Duration::ZERO, std::future::pending::<()>())
            .await
            .expect_err("pending never completes");
        assert!(is_transport_failure(&anyhow::Error::new(elapsed)));
        assert!(!is_transport_failure(&anyhow::anyhow!(
            "protocol violation"
        )));
        let permanent = anyhow::Error::new(SourceFailure::SchemaChanged("key".into()))
            .context(Error::from(ErrorKind::ConnectionReset));
        assert!(!is_transport_failure(&permanent));
    }
}
