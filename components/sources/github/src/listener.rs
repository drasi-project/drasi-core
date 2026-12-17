// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The webhook listener. A delivery is answered `2xx` only once it is
//! committed to the journal, so GitHub's delivery log shows every delivery
//! the source did not take, and the source recovers it from there.
//!
//! | Answer | When |
//! |---|---|
//! | 202 | Admitted, or about a repository the source does not serve (ignored) |
//! | 200 | `ping`, or a delivery already handled (a redelivery) |
//! | 400 | Missing or malformed `X-GitHub-Event` or `X-GitHub-Delivery`, or a body that is not JSON |
//! | 401 | `X-Hub-Signature-256` is missing or is not the body's HMAC with the secret |
//! | 408 | The body did not arrive within `requestTimeoutMs` |
//! | 413 | The body is larger than `maxPayloadBytes` |
//! | 500 | The journal write failed (for example, it is full) |
//! | 503 | Paused or stopping (with `Retry-After`) |

use crate::engine::{Admission, Engine};
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use drasi_github_common::{model::Delivery, webhook};
use drasi_network_common::gate::RequestGate;
use drasi_plugin_sdk::contracts::{runtime::workers::StopRequest, telemetry::ExecutionScope};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};

/// What the routes share.
pub(crate) struct Listener {
    pub(crate) engine: Arc<Engine>,
    pub(crate) gate: Arc<RequestGate>,
    pub(crate) stop: StopRequest,
    /// The listener worker's telemetry scope: each request runs in it, so
    /// what a request logs is attributed to the source.
    pub(crate) telemetry: ExecutionScope,
}

/// The listener's routes: the webhook and `/health`.
pub(crate) fn router(listener: Arc<Listener>, path: &str) -> Router {
    Router::new()
        .route("/health", get(health))
        .route(path, post(deliver))
        .with_state(listener)
}

fn refuse(status: StatusCode, message: &str) -> Response {
    log::debug!("GitHub webhook refused ({status}): {message}");
    let mut response = (status, Json(json!({"error": message}))).into_response();
    if status == StatusCode::SERVICE_UNAVAILABLE {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("1"));
    }
    response
}

async fn health(State(listener): State<Arc<Listener>>) -> Response {
    if listener.stop.is_requested() {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "stopping");
    }
    Json(json!({
        "status": if listener.gate.is_paused() { "paused" } else { "healthy" },
        "service": "github-source",
    }))
    .into_response()
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

async fn deliver(State(listener): State<Arc<Listener>>, request: Request) -> Response {
    let telemetry = listener.telemetry.clone();
    telemetry.scope(admit(listener, request)).await
}

async fn admit(listener: Arc<Listener>, request: Request) -> Response {
    if listener.stop.is_requested() {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "the source is stopping");
    }
    let Some(_admitting) = listener.gate.enter().await else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "the source is paused");
    };
    let config = &listener.engine.config;
    let limit = usize::try_from(config.max_payload_bytes).unwrap_or(usize::MAX);
    let timeout = Duration::from_millis(config.request_timeout_ms);
    let (parts, body) = request.into_parts();
    let declared = header_text(&parts.headers, header::CONTENT_LENGTH.as_str())
        .and_then(|length| length.parse::<u64>().ok());
    if declared.is_some_and(|length| length > config.max_payload_bytes) {
        return refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the delivery is larger than maxPayloadBytes",
        );
    }
    let body = match tokio::time::timeout(timeout, axum::body::to_bytes(body, limit)).await {
        Ok(Ok(body)) => body,
        Ok(Err(error)) if is_length_limit(&error) => {
            return refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                "the delivery is larger than maxPayloadBytes",
            )
        }
        Ok(Err(_)) => return refuse(StatusCode::BAD_REQUEST, "the body could not be read"),
        Err(_) => {
            return refuse(
                StatusCode::REQUEST_TIMEOUT,
                "the body did not arrive in time",
            )
        }
    };
    let headers = &parts.headers;
    if !webhook::verify_any(
        config.secrets(),
        header_text(headers, webhook::SIGNATURE_HEADER),
        &body,
    ) {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "the signature does not match the body",
        );
    }
    let Some(event) = header_text(headers, webhook::EVENT_HEADER)
        .filter(|event| webhook::valid_event_name(event))
    else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "X-GitHub-Event is missing or malformed",
        );
    };
    let Some(id) =
        header_text(headers, webhook::DELIVERY_HEADER).filter(|id| webhook::valid_delivery_id(id))
    else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "X-GitHub-Delivery is missing or malformed",
        );
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return refuse(StatusCode::BAD_REQUEST, "the body is not JSON");
    };
    if event == "ping" {
        log::info!(
            "GitHub: webhook {} pinged the source",
            header_text(headers, webhook::HOOK_ID_HEADER).unwrap_or("?")
        );
        return Json(json!({"pong": true})).into_response();
    }
    let delivery = Delivery {
        id: id.to_owned(),
        event: event.to_owned(),
        delivered_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        payload,
    };
    match tokio::time::timeout(timeout, listener.engine.admit(delivery)).await {
        Ok(Ok(Admission::Admitted)) => {
            (StatusCode::ACCEPTED, Json(json!({"admitted": true}))).into_response()
        }
        Ok(Ok(Admission::Duplicate)) => Json(json!({"duplicate": true})).into_response(),
        Ok(Ok(Admission::Ignored)) => {
            (StatusCode::ACCEPTED, Json(json!({"ignored": true}))).into_response()
        }
        Ok(Err(error)) => {
            log::warn!("GitHub: delivery {id} ({event}) was not admitted: {error:#}");
            refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the delivery was not admitted",
            )
        }
        Err(_) => {
            log::warn!("GitHub: delivery {id} ({event}) was not admitted in time");
            refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the delivery was not admitted in time",
            )
        }
    }
}

fn is_length_limit(error: &axum::Error) -> bool {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = cause {
        if current.is::<http_body_util::LengthLimitError>() {
            return true;
        }
        cause = current.source();
    }
    false
}
