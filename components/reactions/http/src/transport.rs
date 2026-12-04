// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! HTTP client construction, one delivery attempt, and failure
//! classification shared by the reaction and the delivery reaction.
//!
//! Classification uses only the response status and the `reqwest` error kind,
//! never error text. The reaction makes one attempt per request; the graph
//! retries a transient failure, no sooner than a `Retry-After` the
//! destination sent.

use anyhow::Result;
use bytes::Bytes;
use drasi_http_common::http_client::{self, HttpVersion};
use drasi_network_common::{
    client_tls::ClientTls,
    config::{sanitize, DELIVERY_ID_HEADER},
};
use drasi_plugin_sdk::contracts::{runtime::reconnect::parse_retry_after, DeliveryFailure};
use reqwest::{header::HeaderMap, Method, StatusCode};
use std::time::Duration;

/// Largest response body read for diagnostics or to reuse the connection.
pub const MAX_RESPONSE_BODY_BYTES: usize = 4096;

/// Connection settings fixed for the life of one client (one activation).
pub(crate) struct ClientSettings<'a> {
    pub connect_timeout: Duration,
    pub pool_idle_timeout: Duration,
    pub pool_max_idle_per_host: usize,
    pub tls: &'a ClientTls,
}

/// Builds the shared outbound client (`drasi_http_common::http_client`)
/// over HTTP/1.1 that never follows redirects. Per-attempt timeouts are set
/// on each request so they can change in place.
pub(crate) fn build_client(settings: &ClientSettings<'_>) -> Result<reqwest::Client> {
    Ok(http_client::builder(settings.tls, 0, HttpVersion::Http1)?
        .connect_timeout(settings.connect_timeout)
        .pool_idle_timeout(settings.pool_idle_timeout)
        .pool_max_idle_per_host(settings.pool_max_idle_per_host)
        .build()?)
}

/// A destination's response that did not complete the delivery.
#[derive(Debug, thiserror::Error)]
#[error("HTTP destination returned status {status}{}", if body.is_empty() { String::new() } else { format!(": {body}") })]
pub struct StatusError {
    /// The response status.
    pub status: StatusCode,
    /// The first bytes of the response body, sanitized for logs.
    pub body: String,
    /// Whether the status may succeed on retry (see `transient_status`).
    pub retryable: bool,
}

/// Returns whether a transport failure may succeed on retry: connection failures,
/// timeouts and failures while the request was in flight (whose outcome is
/// unknown; the retry carries the same delivery identity).
pub(crate) fn transport_retryable(error: &reqwest::Error) -> bool {
    error.is_connect() || error.is_timeout() || error.is_request()
}

/// Returns whether an error returned by one attempt is worth retrying.
pub(crate) fn retryable(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<StatusError>()
        .is_some_and(|error| error.retryable)
        || error
            .downcast_ref::<crate::delivery::HttpDeliveryError>()
            .is_some_and(crate::delivery::HttpDeliveryError::retryable)
        || error
            .downcast_ref::<reqwest::Error>()
            .is_some_and(transport_retryable)
}

/// Returns whether a destination status may succeed later: 5xx, 408 (timeout), 409
/// (conflict, for example an in-progress duplicate), 425 (too early) and 429
/// (throttled). Every other status rejects the request's content. The HTTP
/// reaction and the delivery reaction share this classification.
pub(crate) fn transient_status(status: StatusCode) -> bool {
    status.is_server_error()
        || status.as_u16() == 425
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::CONFLICT | StatusCode::TOO_MANY_REQUESTS
        )
}

/// Returns the delay a 429 or 503 response requests in its `Retry-After`
/// header.
pub(crate) fn requested_delay(response: &reqwest::Response) -> Option<Duration> {
    matches!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
    )
    .then(|| {
        response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_retry_after)
    })
    .flatten()
}

/// Classifies a failed delivery for the graph, for the HTTP reaction and the
/// delivery handler alike: a retryable status (a [`StatusError`] or a
/// delivery rejection) or transport failure is transient (with the
/// destination's requested delay); anything else, including an unknown
/// error, rejects this request and is permanent.
pub(crate) fn classify(error: anyhow::Error, requested: Option<Duration>) -> anyhow::Error {
    let failure = if retryable(&error) {
        match requested {
            Some(delay) => DeliveryFailure::transient_after(error, delay),
            None => DeliveryFailure::transient(error),
        }
    } else {
        DeliveryFailure::permanent(error)
    };
    failure.into()
}

/// One fully rendered request.
pub(crate) struct Request {
    pub method: Method,
    pub url: String,
    pub headers: HeaderMap,
    pub body: Bytes,
}

/// Per-attempt settings that can change in place.
pub(crate) struct Attempt<'a> {
    pub timeout: Duration,
    pub success: &'a [u16],
}

/// Reads at most `cap` bytes of a response body, ignoring read failures.
pub(crate) async fn read_capped(mut response: reqwest::Response, cap: usize) -> Vec<u8> {
    let mut body = Vec::new();
    while body.len() < cap {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let take = chunk.len().min(cap - body.len());
                body.extend_from_slice(&chunk[..take]);
            }
            _ => break,
        }
    }
    body
}

/// Sends `request` once with the stable `x-drasi-delivery-id`. A response
/// outside the configured success statuses or a transport failure is
/// classified for the graph (see [`classify`]), with the destination's
/// requested delay on a transient failure.
pub(crate) async fn deliver(
    client: &reqwest::Client,
    request: &Request,
    attempt: &Attempt<'_>,
    delivery_id: &str,
) -> Result<()> {
    let sent = client
        .request(request.method.clone(), &request.url)
        .headers(request.headers.clone())
        .header(DELIVERY_ID_HEADER, delivery_id)
        .timeout(attempt.timeout)
        .body(request.body.clone())
        .send()
        .await;
    let (error, requested) = match sent {
        Ok(response) => {
            let status = response.status();
            let requested = requested_delay(&response);
            let body = read_capped(response, MAX_RESPONSE_BODY_BYTES).await;
            if attempt.success.contains(&status.as_u16()) {
                return Ok(());
            }
            let error = StatusError {
                status,
                body: sanitize(&String::from_utf8_lossy(&body)),
                retryable: transient_status(status),
            };
            (anyhow::Error::from(error), requested)
        }
        Err(error) => (anyhow::Error::from(error.without_url()), None),
    };
    Err(classify(error, requested).context("HTTP delivery failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_status_classification() {
        for code in [500u16, 502, 503, 504, 408, 409, 425, 429] {
            assert!(
                transient_status(StatusCode::from_u16(code).unwrap()),
                "{code} should be transient"
            );
        }
        for code in [200u16, 201, 204, 400, 401, 403, 404, 422] {
            assert!(
                !transient_status(StatusCode::from_u16(code).unwrap()),
                "{code} should not be transient"
            );
        }
    }

    #[test]
    fn the_reaction_and_the_delivery_handler_classify_alike() {
        use crate::delivery::HttpDeliveryError;
        use drasi_plugin_sdk::contracts::{delivery_failure_class, DeliveryFailureClass};
        let class = |error: anyhow::Error| delivery_failure_class(&classify(error, None));
        let rejected = |status| HttpDeliveryError::Rejected {
            status,
            message: String::new(),
        };
        assert!(matches!(
            class(rejected(StatusCode::SERVICE_UNAVAILABLE).into()),
            Some(DeliveryFailureClass::Transient { .. })
        ));
        assert_eq!(
            class(rejected(StatusCode::BAD_REQUEST).into()),
            Some(DeliveryFailureClass::Permanent)
        );
        assert_eq!(
            class(HttpDeliveryError::ConfirmationMismatch { cause: None }.into()),
            Some(DeliveryFailureClass::Permanent)
        );
        assert_eq!(
            class(anyhow::anyhow!("an unknown failure")),
            Some(DeliveryFailureClass::Permanent)
        );
    }
}
