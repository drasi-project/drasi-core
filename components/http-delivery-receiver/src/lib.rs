// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The reference receiver of the HTTP delivery reaction's confirmation
//! protocol (`drasi.reaction/http-delivery` in `drasi-reaction-http`).
//!
//! An application hosts [`HttpDeliveryEndpoint`] itself, beside a DrasiLib
//! `DeliveryRunner` that records which operations of each batch completed.
//! The endpoint serves [`DELIVERY_PATH`], derives each batch's identity again
//! from the envelope and the runner's delivery scope, runs the batch through
//! the runner and answers `200` with that identity only after every operation
//! completed. A plugin never depends on this crate: it depends on DrasiLib.
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]

pub use drasi_reaction_http::delivery::DELIVERY_PATH;
use drasi_reaction_http::delivery::{check_message_limit, DeliveryRequest, DELIVERY_VERSION};

use anyhow::Result;
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use drasi_lib::graph::{
    delivery_failure_class, DeliveryError, DeliveryHandler, DeliveryRunner, EnvelopeCodec,
    InputEnvelope, ReplayRejection,
};
use drasi_network_common::config::sanitize;
use std::{num::NonZeroUsize, sync::Arc, time::Duration};
use tokio::sync::{Mutex, Semaphore};
use tokio_util::sync::CancellationToken;

/// Requests processed at once: the runner handles one batch at a time, so
/// further requests are refused with 429 instead of queuing.
pub const ADMISSION_SLOTS: usize = 1;
/// Deadline for processing one admitted request.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The runner, codec and handler that one admitted batch is delivered through.
struct DeliveryState {
    runner: DeliveryRunner,
    codec: EnvelopeCodec,
    handler: Option<Box<dyn DeliveryHandler>>,
}

/// Reference endpoint with bounded admission and actual completion. Stable IDs
/// alone do not make a nontransactional handler's external effects once-only.
/// Shutdown cancels active requests and cleans the runner; the caller then
/// joins its HTTP server and destination connection driver, because this
/// object spawns no worker.
pub struct HttpDeliveryEndpoint {
    delivery: Arc<Mutex<DeliveryState>>,
    admission: Arc<Admission>,
    max_message_bytes: NonZeroUsize,
}

struct Admission {
    slots: Arc<Semaphore>,
    cancelled: CancellationToken,
}

impl HttpDeliveryEndpoint {
    /// Creates the endpoint over an external-mode `runner`, which hands each
    /// admitted batch to `handler`.
    ///
    /// # Errors
    ///
    /// Returns an error if `max_message_bytes` is out of range or `runner`
    /// keeps transactional state.
    pub fn new(
        runner: DeliveryRunner,
        codec: EnvelopeCodec,
        handler: Box<dyn DeliveryHandler>,
        max_message_bytes: NonZeroUsize,
    ) -> Result<Self> {
        check_message_limit(max_message_bytes)?;
        if runner.uses_transactional_state() {
            return Err(DeliveryError::ModeMismatch.into());
        }
        Ok(Self {
            delivery: Arc::new(Mutex::new(DeliveryState {
                runner,
                codec,
                handler: Some(handler),
            })),
            admission: Arc::new(Admission {
                slots: Arc::new(Semaphore::new(ADMISSION_SLOTS)),
                cancelled: CancellationToken::new(),
            }),
            max_message_bytes,
        })
    }

    /// Returns the router serving [`DELIVERY_PATH`], with the body limit
    /// and the single admission slot.
    pub fn router(&self) -> Router {
        Router::new()
            .route(DELIVERY_PATH, post(deliver))
            .with_state(self.delivery.clone())
            .layer(DefaultBodyLimit::max(self.max_message_bytes.get()))
            .layer(middleware::from_fn_with_state(
                self.admission.clone(),
                admit,
            ))
    }

    /// Refuses new requests, cancels active ones, shuts the runner down and
    /// drops the handler.
    ///
    /// # Errors
    ///
    /// Returns an error if the runner fails to shut down.
    pub async fn shutdown(&self) -> Result<()> {
        self.admission.slots.close();
        self.admission.cancelled.cancel();
        let mut delivery = self.delivery.lock().await;
        delivery.runner.shutdown().await?;
        delivery.handler.take();
        Ok(())
    }
}

/// Logs the internal cause and answers with only a generic description of
/// the status, so clients learn nothing about internal state.
fn failure(status: StatusCode, error: anyhow::Error) -> Response {
    log::warn!(
        "HTTP delivery request failed: status={} error={}",
        status.as_u16(),
        sanitize(&format!("{error:#}"))
    );
    let message = match status {
        StatusCode::BAD_REQUEST => "invalid delivery request",
        StatusCode::CONFLICT => "delivery conflicts with recorded progress",
        StatusCode::UNPROCESSABLE_ENTITY => "delivery was rejected",
        StatusCode::TOO_MANY_REQUESTS => "delivery endpoint is busy",
        StatusCode::GATEWAY_TIMEOUT => "delivery timed out",
        _ => "delivery endpoint is unavailable",
    };
    (status, Json(serde_json::json!({"error": message}))).into_response()
}

async fn admit(State(admission): State<Arc<Admission>>, request: Request, next: Next) -> Response {
    let _permit = match admission.slots.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(error) => {
            let status = if error == tokio::sync::TryAcquireError::Closed {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::TOO_MANY_REQUESTS
            };
            return failure(status, error.into());
        }
    };
    tokio::select! {
        biased;
        _ = admission.cancelled.cancelled() => failure(StatusCode::SERVICE_UNAVAILABLE, anyhow::anyhow!("delivery endpoint is stopping")),
        result = tokio::time::timeout(REQUEST_TIMEOUT, next.run(request)) => match result {
            Ok(response) => response,
            Err(error) => failure(StatusCode::GATEWAY_TIMEOUT, error.into()),
        },
    }
}

async fn deliver(
    State(delivery): State<Arc<Mutex<DeliveryState>>>,
    Json(batch): Json<DeliveryRequest>,
) -> Response {
    let mut delivery = delivery.lock().await;
    let DeliveryState {
        runner,
        codec,
        handler,
    } = &mut *delivery;
    let Some(handler) = handler.as_mut() else {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            anyhow::anyhow!("delivery endpoint is stopped"),
        );
    };
    if batch.version != DELIVERY_VERSION {
        return failure(
            StatusCode::BAD_REQUEST,
            anyhow::anyhow!("unsupported HTTP delivery version"),
        );
    }
    let envelope = match codec.decode(batch.envelope.get().as_bytes()) {
        Ok(envelope) => envelope,
        Err(error) => return failure(StatusCode::BAD_REQUEST, error.into()),
    };
    let input = InputEnvelope {
        execution_context: Default::default(),
        port: batch.port,
        envelope,
    };
    let identity = match runner.batch_identity(&input) {
        Ok(identity) => identity,
        Err(error) => return failure(StatusCode::BAD_REQUEST, error),
    };
    if identity != batch.identity {
        return failure(
            StatusCode::CONFLICT,
            anyhow::anyhow!("delivery identity does not match actual content and subscriber scope"),
        );
    }
    match runner.deliver(&input, handler.as_mut()).await {
        Ok(()) => Json(identity).into_response(),
        Err(error) => {
            let status = match error.downcast_ref::<DeliveryError>() {
                Some(DeliveryError::Handling { source, .. })
                    if delivery_failure_class(source).is_some_and(|class| class.is_permanent()) =>
                {
                    StatusCode::UNPROCESSABLE_ENTITY
                }
                Some(
                    DeliveryError::Pending { .. }
                    | DeliveryError::StreamCapacity
                    | DeliveryError::ScopeMismatch
                    | DeliveryError::ModeMismatch,
                ) => StatusCode::CONFLICT,
                _ if error.downcast_ref::<ReplayRejection>().is_some() => StatusCode::CONFLICT,
                _ => StatusCode::SERVICE_UNAVAILABLE,
            };
            failure(status, error)
        }
    }
}

#[cfg(test)]
mod tests;
