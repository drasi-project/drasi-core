// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One mapping from an ingress refusal to a protocol status, used by every
//! HTTP and gRPC listener (the HTTP and gRPC sources and both OTLP
//! transports).
//!
//! | Kind | HTTP | gRPC |
//! |---|---|---|
//! | `Stopped`, `Paused`, `Overloaded`, `Uncertain` | 503 + `Retry-After: 1` | `UNAVAILABLE` |
//! | `Timeout` | 503 + `Retry-After: 1` | `DEADLINE_EXCEEDED`, or `UNAVAILABLE` with [`TimeoutStatus::Unavailable`] |
//! | `RateLimited` | 429 + `Retry-After: 1` | `RESOURCE_EXHAUSTED` |
//! | `Unauthorized` | 401 + `WWW-Authenticate: Bearer` | `UNAUTHENTICATED` |
//! | `Invalid` | 400 | `INVALID_ARGUMENT` |
//! | `Failed` | 500 | `INTERNAL` |
//!
//! Every 429 and 503 is a refusal the client may retry, so every one carries
//! `Retry-After`.

use super::IngressErrorKind;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};

/// The `Retry-After` value, in seconds, of a retryable refusal.
pub const RETRY_AFTER_SECONDS: u64 = 1;

/// The gRPC status of an admission timeout. A plain gRPC client reads
/// `DEADLINE_EXCEEDED` as the server's deadline; OTLP exporters retry
/// `UNAVAILABLE`, so the OTLP transports choose it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TimeoutStatus {
    #[default]
    DeadlineExceeded,
    Unavailable,
}

/// `google.rpc.Code` values (the gRPC status codes).
mod code {
    pub(super) const INVALID_ARGUMENT: i32 = 3;
    pub(super) const DEADLINE_EXCEEDED: i32 = 4;
    pub(super) const RESOURCE_EXHAUSTED: i32 = 8;
    pub(super) const INTERNAL: i32 = 13;
    pub(super) const UNAVAILABLE: i32 = 14;
    pub(super) const UNAUTHENTICATED: i32 = 16;
}

impl IngressErrorKind {
    /// The HTTP status of this refusal.
    pub fn http_status(self) -> StatusCode {
        use IngressErrorKind::*;
        match self {
            Stopped | Paused | Overloaded | Timeout | Uncertain => StatusCode::SERVICE_UNAVAILABLE,
            RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Unauthorized => StatusCode::UNAUTHORIZED,
            Invalid => StatusCode::BAD_REQUEST,
            Failed => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The gRPC status code (`google.rpc.Code`) of this refusal.
    pub fn rpc_code(self, timeout: TimeoutStatus) -> i32 {
        use IngressErrorKind::*;
        match self {
            Stopped | Paused | Overloaded | Uncertain => code::UNAVAILABLE,
            Timeout => match timeout {
                TimeoutStatus::DeadlineExceeded => code::DEADLINE_EXCEEDED,
                TimeoutStatus::Unavailable => code::UNAVAILABLE,
            },
            RateLimited => code::RESOURCE_EXHAUSTED,
            Unauthorized => code::UNAUTHENTICATED,
            Invalid => code::INVALID_ARGUMENT,
            Failed => code::INTERNAL,
        }
    }
}

/// Sets the headers of a refusal with `status`: `Retry-After` on a 429 or
/// 503, `WWW-Authenticate: Bearer` on a 401. Either header is removed for
/// any other status, so a listener that narrows a refusal's status (for
/// example to 413) calls this again.
pub fn set_refusal_headers(status: StatusCode, headers: &mut HeaderMap) {
    if matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
    ) {
        headers.insert(header::RETRY_AFTER, HeaderValue::from(RETRY_AFTER_SECONDS));
    } else {
        headers.remove(header::RETRY_AFTER);
    }
    if status == StatusCode::UNAUTHORIZED {
        headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    } else {
        headers.remove(header::WWW_AUTHENTICATE);
    }
}

/// The gRPC status of a refusal.
#[cfg(feature = "grpc-listener")]
pub fn grpc_status(error: &super::IngressError, timeout: TimeoutStatus) -> tonic::Status {
    tonic::Status::new(
        tonic::Code::from_i32(error.kind.rpc_code(timeout)),
        error.message.clone(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use IngressErrorKind::*;

    const KINDS: [IngressErrorKind; 9] = [
        Stopped,
        Paused,
        Overloaded,
        Timeout,
        RateLimited,
        Unauthorized,
        Invalid,
        Uncertain,
        Failed,
    ];

    #[test]
    fn every_retryable_refusal_carries_retry_after() {
        for kind in KINDS {
            let mut headers = HeaderMap::new();
            set_refusal_headers(kind.http_status(), &mut headers);
            let retryable = matches!(
                kind,
                Stopped | Paused | Overloaded | Timeout | RateLimited | Uncertain
            );
            // Timeout and Uncertain used to answer 503 without Retry-After
            // on the HTTP source.
            assert_eq!(
                headers
                    .get(header::RETRY_AFTER)
                    .map(|value| value.as_bytes()),
                retryable.then_some(b"1".as_slice()),
                "{kind:?}"
            );
            assert_eq!(
                headers.contains_key(header::WWW_AUTHENTICATE),
                kind == Unauthorized,
                "{kind:?}"
            );
        }
        // Narrowing a refusal's status drops headers that no longer apply.
        let mut headers = HeaderMap::new();
        set_refusal_headers(StatusCode::SERVICE_UNAVAILABLE, &mut headers);
        set_refusal_headers(StatusCode::PAYLOAD_TOO_LARGE, &mut headers);
        assert!(headers.is_empty());
    }

    #[test]
    fn timeout_is_the_only_kind_whose_grpc_code_is_a_choice() {
        for kind in KINDS {
            let deadline = kind.rpc_code(TimeoutStatus::DeadlineExceeded);
            let unavailable = kind.rpc_code(TimeoutStatus::Unavailable);
            if kind == Timeout {
                assert_eq!((deadline, unavailable), (4, 14));
            } else {
                assert_eq!(deadline, unavailable, "{kind:?}");
            }
        }
        assert_eq!(
            KINDS.map(|kind| kind.rpc_code(TimeoutStatus::default())),
            [14, 14, 14, 4, 8, 16, 3, 14, 13]
        );
    }
}
