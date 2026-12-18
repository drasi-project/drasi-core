// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_plugin_sdk::{AdmissionError, AdmissionErrorKind};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Invalid,
    Incompatible,
    Busy,
    Conflict,
    Expired,
    Gap,
    StateLost,
    StaleGeneration,
    Closed,
    Sealed,
    AcceptanceUnknown,
    Storage,
}

/// The longest message sent to a peer.
const MAX_MESSAGE_BYTES: usize = 512;

type Cause = Arc<dyn std::error::Error + Send + Sync>;

/// A wire-safe error, never a successful EOF or an implied rollback.
///
/// A local cause stays in the error's source chain. The peer receives only
/// the code and one message that includes the cause's text.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(from = "WireError", into = "WireError")]
pub struct BridgeError {
    pub code: ErrorCode,
    /// The context; the cause's text is in [`std::error::Error::source`]
    /// locally and appended to the message on the wire.
    pub message: String,
    cause: Option<Cause>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireError {
    code: ErrorCode,
    message: String,
}

impl From<WireError> for BridgeError {
    fn from(wire: WireError) -> Self {
        Self::new(wire.code, wire.message)
    }
}

impl From<BridgeError> for WireError {
    fn from(error: BridgeError) -> Self {
        Self {
            code: error.code,
            message: error.wire_message(),
        }
    }
}

fn bounded(mut message: String) -> String {
    if message.len() > MAX_MESSAGE_BYTES {
        let mut end = MAX_MESSAGE_BYTES;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
    }
    message
}

/// Two errors are equal when the peer would receive the same error.
impl PartialEq for BridgeError {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code && self.wire_message() == other.wire_message()
    }
}

impl Eq for BridgeError {}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() {
            write!(f, "{:?}", self.code)
        } else {
            write!(f, "{:?}: {}", self.code, self.message)
        }
    }
}

impl std::error::Error for BridgeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause
            .as_deref()
            .map(|cause| cause as &(dyn std::error::Error + 'static))
    }
}

impl BridgeError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: bounded(message.into()),
            cause: None,
        }
    }

    /// An error whose whole description is `cause`, kept as its source.
    pub fn caused(
        code: ErrorCode,
        cause: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        Self {
            code,
            message: String::new(),
            cause: Some(Arc::from(cause.into())),
        }
    }

    /// The message the peer receives: the context and the cause's text.
    pub(crate) fn wire_message(&self) -> String {
        match &self.cause {
            None => self.message.clone(),
            Some(cause) if self.message.is_empty() => bounded(cause.to_string()),
            Some(cause) => bounded(format!("{}: {cause}", self.message)),
        }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Invalid, message)
    }

    /// Input the bridge cannot accept, described by `cause`.
    pub(crate) fn invalid_cause(
        cause: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        Self::caused(ErrorCode::Invalid, cause)
    }

    /// I/O whose outcome is unknown, so acceptance must be resolved.
    pub(crate) fn unknown(cause: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        Self::caused(ErrorCode::AcceptanceUnknown, cause)
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self.code,
            ErrorCode::Busy
                | ErrorCode::Closed
                | ErrorCode::AcceptanceUnknown
                | ErrorCode::StaleGeneration
        )
    }
}

impl From<AdmissionError> for BridgeError {
    fn from(error: AdmissionError) -> Self {
        use AdmissionErrorKind as Kind;
        let code = match error.kind {
            Kind::Busy | Kind::CapacityExhausted => ErrorCode::Busy,
            Kind::Closed => ErrorCode::Closed,
            Kind::AcceptanceUnknown | Kind::MetadataUnknown => ErrorCode::AcceptanceUnknown,
            Kind::SessionExpired => ErrorCode::StateLost,
            Kind::ReceiptExpired => ErrorCode::Expired,
            Kind::Sequence => ErrorCode::Gap,
            Kind::PayloadConflict => ErrorCode::Conflict,
            Kind::NotEnabled | Kind::PendingObligations | Kind::IdentifierTooLong => {
                ErrorCode::Storage
            }
            Kind::Invalid => ErrorCode::Invalid,
        };
        Self::caused(code, error)
    }
}

pub type Result<T> = std::result::Result<T, BridgeError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cause_stays_local_and_its_text_reaches_the_peer() {
        let cause = std::io::Error::other("disk full");
        let error = BridgeError::caused(ErrorCode::Storage, cause);
        let source = std::error::Error::source(&error).expect("the cause is kept");
        assert_eq!(source.to_string(), "disk full");
        let wire = rmp_serde::to_vec(&error).expect("encodes");
        let received: BridgeError = rmp_serde::from_slice(&wire).expect("decodes");
        assert_eq!(received.code, ErrorCode::Storage);
        assert_eq!(received.message, "disk full");
        assert_eq!(received, error);
    }
}
