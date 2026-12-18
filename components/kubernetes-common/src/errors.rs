// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! Fatal versus transient Kubernetes API failures.
//!
//! A request the API server rejects for the request itself (400 Bad Request,
//! 401 Unauthorized, 403 Forbidden, 404 Not Found, 422 Invalid) fails the same
//! way on every retry: the component fails with a terminal error naming the
//! target and status. Everything else (connection failures, timeouts, 410
//! Gone, 429 and 5xx) is transient and retried with backoff.

use drasi_plugin_sdk::contracts::{ClassifiedError, FailureKind};
use kube::runtime::watcher;

/// Preserves the API cause while publishing the shared failure taxonomy.
pub fn classify(error: anyhow::Error) -> anyhow::Error {
    let kind = match error.downcast_ref::<ApiFailure>() {
        Some(ApiFailure::Rejected {
            code: 401 | 403, ..
        }) => FailureKind::Authentication,
        Some(ApiFailure::Rejected {
            code: 400 | 422, ..
        }) => FailureKind::Configuration,
        Some(ApiFailure::Rejected { .. } | ApiFailure::Unusable { .. }) => FailureKind::Unsupported,
        Some(ApiFailure::Transient { .. }) => FailureKind::Transient,
        None => match error.downcast_ref::<drasi_plugin_sdk::CredentialError>() {
            Some(error) if error.is_retryable() => FailureKind::Transient,
            Some(_) => FailureKind::Authentication,
            None => return error,
        },
    };
    ClassifiedError::new(kind, error).into()
}

/// Statuses that retrying cannot cure.
pub fn is_fatal_status(code: u16) -> bool {
    matches!(code, 400 | 401 | 403 | 404 | 422)
}

/// A classified Kubernetes API failure for one operation on one target.
#[derive(Debug, thiserror::Error)]
pub enum ApiFailure {
    /// The API server refused the request; retrying cannot succeed.
    #[error("{context}: Kubernetes API returned {code} {reason}: {message}")]
    Rejected {
        context: String,
        code: u16,
        reason: String,
        message: String,
    },
    /// The configured resource or client cannot be used (unknown kind, no
    /// list/watch verb, no client configuration).
    #[error("{context}: {message}")]
    Unusable { context: String, message: String },
    /// A failure that may succeed when retried.
    #[error("{context}: {source}")]
    Transient {
        context: String,
        #[source]
        source: anyhow::Error,
    },
}

impl ApiFailure {
    pub fn is_fatal(&self) -> bool {
        !matches!(self, Self::Transient { .. })
    }

    /// `410 Gone`: the requested resourceVersion or continue token expired;
    /// the read must restart from a fresh list.
    pub fn is_expired(&self) -> bool {
        matches!(self, Self::Transient { source, .. }
            if matches!(source.downcast_ref::<kube::Error>(), Some(kube::Error::Api(status)) if status.code == 410)
                || matches!(source.downcast_ref::<watcher::Error>(), Some(watcher::Error::WatchError(status)) if status.code == 410))
    }

    pub fn rejected(context: impl Into<String>, code: u16, reason: &str, message: &str) -> Self {
        Self::Rejected {
            context: context.into(),
            code,
            reason: reason.to_owned(),
            message: message.to_owned(),
        }
    }

    pub fn unusable(context: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Unusable {
            context: context.into(),
            message: message.into(),
        }
    }

    /// Classifies a client error.
    pub fn from_kube(context: impl Into<String>, error: kube::Error) -> Self {
        let context = context.into();
        match error {
            kube::Error::Api(status) if is_fatal_status(status.code) => {
                Self::rejected(context, status.code, &status.reason, &status.message)
            }
            kube::Error::Discovery(error) => Self::unusable(context, error.to_string()),
            error @ (kube::Error::InferConfig(_) | kube::Error::InferKubeconfig(_)) => {
                Self::unusable(context, error.to_string())
            }
            error => Self::Transient {
                context,
                source: error.into(),
            },
        }
    }

    /// Classifies an error yielded by a running watcher.
    pub fn from_watcher(context: impl Into<String>, error: watcher::Error) -> Self {
        let context = context.into();
        match error {
            watcher::Error::InitialListFailed(error)
            | watcher::Error::WatchStartFailed(error)
            | watcher::Error::WatchFailed(error) => Self::from_kube(context, error),
            watcher::Error::WatchError(status) if is_fatal_status(status.code) => {
                Self::rejected(context, status.code, &status.reason, &status.message)
            }
            watcher::Error::NoResourceVersion => Self::unusable(
                context,
                "the API returned no resourceVersion; the resource does not support watch",
            ),
            error => Self::Transient {
                context,
                source: error.into(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kube::core::Status;

    fn status(code: u16) -> Box<Status> {
        Box::new(Status::failure("mock", "Mock").with_code(code))
    }

    #[test]
    fn statuses_are_classified() {
        for code in [400, 401, 403, 404, 422] {
            assert!(ApiFailure::from_kube("t", kube::Error::Api(status(code))).is_fatal());
            assert!(
                ApiFailure::from_watcher("t", watcher::Error::WatchError(status(code))).is_fatal()
            );
        }
        for code in [409, 410, 429, 500, 502, 503, 504] {
            assert!(!ApiFailure::from_kube("t", kube::Error::Api(status(code))).is_fatal());
            assert!(
                !ApiFailure::from_watcher("t", watcher::Error::WatchError(status(code))).is_fatal()
            );
        }
        assert!(ApiFailure::from_watcher(
            "t",
            watcher::Error::InitialListFailed(kube::Error::Api(status(403)))
        )
        .is_fatal());
        assert!(ApiFailure::from_watcher("t", watcher::Error::NoResourceVersion).is_fatal());
        assert!(
            !ApiFailure::from_kube("t", kube::Error::LinesCodecMaxLineLengthExceeded).is_fatal()
        );
        assert!(ApiFailure::from_kube("t", kube::Error::Api(status(410))).is_expired());
        assert!(!ApiFailure::from_kube("t", kube::Error::Api(status(500))).is_expired());
    }

    #[test]
    fn messages_name_the_target_and_status() {
        let failure = ApiFailure::from_kube(
            "list v1 Pod in namespace apps",
            kube::Error::Api(status(403)),
        );
        let message = failure.to_string();
        assert!(
            message.contains("list v1 Pod in namespace apps"),
            "{message}"
        );
        assert!(message.contains("403"), "{message}");
    }
}
