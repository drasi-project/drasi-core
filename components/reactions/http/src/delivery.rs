// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Batch-confirming HTTP delivery for the host `DeliveryRunner`
//! (`DeliveryReactionMode::External`). The `drasi.reaction/http-delivery` factory
//! constructs [`HttpDeliveryHandler`]; the receiving endpoint's handler still
//! defines effect safety.

use anyhow::Result;
use async_trait::async_trait;
use axum::http::StatusCode;
use drasi_network_common::config::{sanitize, SecretString, DELIVERY_ID_HEADER};
use drasi_plugin_sdk::contracts::{
    DeliveryBatchIdentity, DeliveryFailure, DeliveryHandler, DeliveryItem, EnvelopeCodec,
    PermanentFailurePolicy, PortId,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{num::NonZeroUsize, time::Duration};

/// Path the reference receiver serves (`HttpDeliveryEndpoint` in
/// `drasi-http-delivery-receiver`).
pub const DELIVERY_PATH: &str = "/drasi/delivery/v1";
/// Upper bound on one delivery request.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// Upper bound on one delivery attempt's timeout.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(60);
/// Largest confirmation or rejection body read from the endpoint.
pub const MAX_RESPONSE_BYTES: usize = 4096;

/// The version of the delivery request format this crate sends.
pub const DELIVERY_VERSION: u32 = 1;

/// Refuses a message limit above [`MAX_MESSAGE_BYTES`].
///
/// # Errors
///
/// Returns an error when `value` exceeds [`MAX_MESSAGE_BYTES`].
pub fn check_message_limit(value: NonZeroUsize) -> Result<()> {
    anyhow::ensure!(
        value.get() <= MAX_MESSAGE_BYTES,
        "HTTP delivery messages must not exceed 16 MiB"
    );
    Ok(())
}

/// One delivery request: the body the delivery reaction posts to the
/// confirming endpoint, which answers `200` with exactly `identity` once it
/// has completed the whole batch.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryRequest {
    /// The request format, [`DELIVERY_VERSION`].
    pub version: u32,
    /// The reaction's input port the batch arrived on.
    pub port: PortId,
    /// The batch identity the endpoint confirms.
    pub identity: DeliveryBatchIdentity,
    /// The input envelope, encoded with the subscriber's envelope codec.
    pub envelope: Box<RawValue>,
}

/// Why the delivery endpoint did not complete a batch.
#[derive(Debug, thiserror::Error)]
pub enum HttpDeliveryError {
    /// The endpoint answered a status other than `200`.
    #[error("delivery endpoint rejected the batch ({status}): {message}")]
    Rejected {
        /// The response status.
        status: StatusCode,
        /// The endpoint's (sanitized, truncated) response body.
        message: String,
    },
    /// The endpoint answered `200` without confirming exactly this batch.
    #[error("delivery endpoint did not confirm the exact completed batch")]
    ConfirmationMismatch {
        /// Why the confirmation could not be read, when it was not a batch
        /// identity at all.
        #[source]
        cause: Option<serde_json::Error>,
    },
}

impl HttpDeliveryError {
    /// Whether a later attempt may succeed: a rejection with a transient
    /// status (5xx, 408, 409, 425 or 429, as for the HTTP reaction); a
    /// confirmation mismatch is permanent.
    pub fn retryable(&self) -> bool {
        match self {
            Self::Rejected { status, .. } => crate::transport::transient_status(*status),
            Self::ConfirmationMismatch { .. } => false,
        }
    }
}

/// Sends the full batch once, not once per operation. Only an exact whole-batch
/// confirmation lets subsequent local operations complete without another request.
pub struct HttpDeliveryHandler {
    client: reqwest::Client,
    endpoint: reqwest::Url,
    codec: EnvelopeCodec,
    max_message_bytes: NonZeroUsize,
    timeout: Duration,
    authorization: Option<reqwest::header::HeaderValue>,
    confirmed: Option<DeliveryBatchIdentity>,
    policy: PermanentFailurePolicy,
    /// The last batch the endpoint rejected permanently under `skip`, with
    /// the rejection: its remaining operations are skipped without resending.
    rejected: Option<(DeliveryBatchIdentity, String)>,
}

impl HttpDeliveryHandler {
    /// Creates a handler that posts each batch to `endpoint`, refusing a
    /// request larger than `max_message_bytes` and bounding each attempt by
    /// `timeout`.
    ///
    /// # Errors
    ///
    /// Returns an error for an endpoint that is not an http(s) URL without a
    /// fragment, or a `max_message_bytes` or `timeout` out of range.
    pub fn new(
        client: reqwest::Client,
        endpoint: reqwest::Url,
        codec: EnvelopeCodec,
        max_message_bytes: NonZeroUsize,
        timeout: Duration,
    ) -> Result<Self> {
        anyhow::ensure!(
            matches!(endpoint.scheme(), "http" | "https") && endpoint.fragment().is_none(),
            "invalid HTTP delivery URL"
        );
        let mut handler = Self {
            client,
            endpoint,
            codec,
            max_message_bytes,
            timeout,
            authorization: None,
            confirmed: None,
            policy: PermanentFailurePolicy::Stall,
            rejected: None,
        };
        handler.set_options(max_message_bytes, timeout, None)?;
        Ok(handler)
    }

    /// Sets the declared permanent-failure policy. Under `skip`, a batch the
    /// endpoint rejects permanently is settled as skipped
    /// ([`DeliveryFailure::skipped`]): the host `DeliveryRunner`'s ledger,
    /// this reaction's only progress, records each of its operations as
    /// completed, atomically, so the skip is never repeated on replay.
    pub fn with_permanent_failure(mut self, policy: PermanentFailurePolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Replaces the per-request settings, keeping the client, endpoint and
    /// the last confirmed batch.
    pub fn set_options(
        &mut self,
        max_message_bytes: NonZeroUsize,
        timeout: Duration,
        token: Option<&SecretString>,
    ) -> Result<()> {
        check_message_limit(max_message_bytes)?;
        anyhow::ensure!(
            !timeout.is_zero() && timeout <= MAX_TIMEOUT,
            "HTTP delivery timeout must be positive and at most 60 seconds"
        );
        let authorization = token
            .map(|token| {
                let mut value =
                    reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token.expose()))?;
                value.set_sensitive(true);
                anyhow::Ok(value)
            })
            .transpose()?;
        self.max_message_bytes = max_message_bytes;
        self.timeout = timeout;
        self.authorization = authorization;
        Ok(())
    }
}

#[async_trait]
impl DeliveryHandler for HttpDeliveryHandler {
    async fn handle(&mut self, item: DeliveryItem<'_>) -> Result<()> {
        let identity = item.batch_identity()?;
        if let Some((rejected, reason)) = &self.rejected {
            if *rejected == identity {
                return Err(DeliveryFailure::skipped(anyhow::anyhow!(
                    "the delivery endpoint rejected this batch: {reason}"
                ))
                .into());
            }
        }
        let result = self.send(item).await;
        match result {
            Err(error)
                if self.policy == PermanentFailurePolicy::Skip
                    && matches!(
                        error
                            .downcast_ref::<DeliveryFailure>()
                            .map(DeliveryFailure::class),
                        Some(drasi_plugin_sdk::contracts::DeliveryFailureClass::Permanent)
                    )
                    && error.chain().any(|cause| {
                        matches!(
                            cause.downcast_ref(),
                            Some(HttpDeliveryError::Rejected { .. })
                        )
                    }) =>
            {
                self.rejected = Some((identity, format!("{error:#}")));
                Err(DeliveryFailure::skipped(error).into())
            }
            result => result,
        }
    }
}

impl HttpDeliveryHandler {
    async fn send(&mut self, item: DeliveryItem<'_>) -> Result<()> {
        let identity = item.batch_identity()?;
        if self.confirmed.as_ref() == Some(&identity) {
            return Ok(());
        }
        let batch = DeliveryRequest {
            version: DELIVERY_VERSION,
            port: item.port.clone(),
            identity: identity.clone(),
            envelope: RawValue::from_string(String::from_utf8(
                self.codec.encode(item.envelope)?.to_vec(),
            )?)?,
        };
        let bytes = serde_json::to_vec(&batch)?;
        anyhow::ensure!(
            bytes.len() <= self.max_message_bytes.get(),
            "HTTP delivery request exceeds its configured limit"
        );
        // The batch identity is stable across retries and replays, so the
        // endpoint can deduplicate on it.
        let delivery_id = format!("{}/{}", identity.stream(), identity.sequence());
        let mut request = self
            .client
            .post(self.endpoint.clone())
            .timeout(self.timeout)
            .header("content-type", "application/json")
            .header(DELIVERY_ID_HEADER, delivery_id);
        if let Some(authorization) = &self.authorization {
            request = request.header(reqwest::header::AUTHORIZATION, authorization.clone());
        }
        let mut response = request
            .body(bytes)
            .send()
            .await
            .map_err(|error| crate::transport::classify(error.without_url().into(), None))?;
        let status = response.status();
        if status != StatusCode::OK {
            let requested = crate::transport::requested_delay(&response);
            let body = crate::transport::read_capped(response, MAX_RESPONSE_BYTES).await;
            return Err(crate::transport::classify(
                HttpDeliveryError::Rejected {
                    status,
                    message: sanitize(&String::from_utf8_lossy(&body)),
                }
                .into(),
                requested,
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            anyhow::ensure!(
                chunk.len() <= MAX_RESPONSE_BYTES - bytes.len(),
                "HTTP delivery confirmation exceeds {MAX_RESPONSE_BYTES} bytes"
            );
            bytes.extend_from_slice(&chunk);
        }
        let confirmed: DeliveryBatchIdentity = serde_json::from_slice(&bytes).map_err(|cause| {
            crate::transport::classify(
                HttpDeliveryError::ConfirmationMismatch { cause: Some(cause) }.into(),
                None,
            )
        })?;
        if confirmed != identity {
            return Err(crate::transport::classify(
                HttpDeliveryError::ConfirmationMismatch { cause: None }.into(),
                None,
            ));
        }
        self.confirmed = Some(confirmed);
        Ok(())
    }
}
