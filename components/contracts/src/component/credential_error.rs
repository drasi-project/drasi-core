// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The failure of an on-demand credential request, classified with the
//! component failure taxonomy wherever it travels in an error chain.

use std::fmt;

use super::failure_kind::FailureKind;

/// Why an on-demand credential request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialErrorKind {
    /// Outside the component's activation.
    Closed,
    /// Too many requests in flight.
    Busy,
    /// The identity has no such credentials.
    NotFound,
    /// The identity provider refused the request.
    Denied,
    /// The request is invalid.
    Invalid,
    /// Temporarily unavailable, including a Host deadline.
    Unavailable,
    /// Any other failure.
    Failed,
}

/// An on-demand credential request failed.
///
/// [`crate::failure_kind`] classifies it anywhere in an error chain (see
/// [`Self::failure_kind`]), so a component that returns it with `?`, through
/// a lifecycle hook or the plugin ABI, fails as the credential error says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialError {
    /// Why it failed.
    pub kind: CredentialErrorKind,
    /// A message without credential material.
    pub message: String,
}

impl CredentialError {
    /// Returns whether the request may succeed if retried (busy or unavailable).
    pub fn is_retryable(&self) -> bool {
        matches!(
            self.kind,
            CredentialErrorKind::Busy | CredentialErrorKind::Unavailable
        )
    }

    /// Returns the [`FailureKind`] of a component failure this credential
    /// error causes: a missing, refused or invalid credential is an
    /// authentication failure; a busy or unavailable provider is transient;
    /// a closed service or any other failure is unclassified.
    pub fn failure_kind(&self) -> Option<FailureKind> {
        match self.kind {
            CredentialErrorKind::NotFound
            | CredentialErrorKind::Denied
            | CredentialErrorKind::Invalid => Some(FailureKind::Authentication),
            CredentialErrorKind::Busy | CredentialErrorKind::Unavailable => {
                Some(FailureKind::Transient)
            }
            CredentialErrorKind::Closed | CredentialErrorKind::Failed => None,
        }
    }
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "credential request failed ({:?}): {}",
            self.kind, self.message
        )
    }
}

impl std::error::Error for CredentialError {}
