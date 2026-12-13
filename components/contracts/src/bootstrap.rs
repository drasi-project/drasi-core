// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

pub(crate) mod session;
pub(crate) mod snapshot_reader;

use crate::{ChangeEnvelope, ComponentId, StreamId};
use async_trait::async_trait;
use bytes::Bytes;
use drasi_core_types::interface::StorageDurability;
use futures_core::Stream;
use std::pin::Pin;
/// The largest bootstrap state a provider keeps, in bytes.
pub const MAX_BOOTSTRAP_STATE_BYTES: usize = 65536;

/// Checks that bootstrap state is nonempty and at most
/// [`MAX_BOOTSTRAP_STATE_BYTES`] bytes.
pub fn validate_bootstrap_state(state: &[u8]) -> anyhow::Result<()> {
    anyhow::ensure!(
        !state.is_empty() && state.len() <= MAX_BOOTSTRAP_STATE_BYTES,
        "bootstrap state must contain 1..={MAX_BOOTSTRAP_STATE_BYTES} bytes"
    );
    Ok(())
}
/// The checkpoint key under which a query keeps its provider's bootstrap
/// state.
pub const BOOTSTRAP_STATE_CHECKPOINT: &str = "\0computation:query-bootstrap-state:v1";
/// The checkpoint key that records whether a component's bootstrap completed.
pub const BOOTSTRAP_COMPLETE_CHECKPOINT: &str = "\0computation:processing-bootstrap-complete:v1";

/// The bootstrap status of a durable-bootstrap subscriber, recovered on restart.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapStatus {
    /// Whether the component has a bootstrap input configured.
    pub configured: bool,
    /// Whether its bootstrap completed.
    pub complete: bool,
    /// Whether its recovery policy allows an automatic reset.
    pub reset_allowed: bool,
}

/// What a completed bootstrap snapshot reached.
#[derive(Default)]
pub struct BootstrapCompletion {
    /// The source watermarks the snapshot reached.
    pub watermarks: Vec<BootstrapWatermark>,
    /// The provider's completion state, if any.
    pub state: Option<Bytes>,
}

/// The durable bootstrap state a provider keeps in its subscriber's storage.
///
/// Bounded connector handover metadata in the query's own transaction domain.
/// Writes finish before external initialization effects may begin. State survives
/// an explicit query reset, so a connector can identify its unfinished resources.
/// Query deprovisioning removes it. The provider must not retain this borrowed service.
#[async_trait]
pub trait BootstrapState: Send + Sync {
    /// Returns what the state survives.
    fn durability(&self) -> StorageDurability;
    /// Reads the stored state, if any.
    ///
    /// # Errors
    ///
    /// Returns an error when the state cannot be read.
    async fn read(&self) -> anyhow::Result<Option<Bytes>>;
    /// Writes the state, replacing any stored state.
    ///
    /// # Errors
    ///
    /// Returns an error when the state cannot be written or exceeds
    /// [`MAX_BOOTSTRAP_STATE_BYTES`].
    async fn write(&self, state: Bytes) -> anyhow::Result<()>;
}

/// The position a bootstrap snapshot reached on one stream.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapWatermark {
    /// The stream the watermark belongs to.
    pub stream: StreamId,
    /// The source whose position this is, for a source-driver watermark.
    pub source_id: Option<ComponentId>,
    /// The stream's logical sequence.
    pub sequence: u64,
    /// The source's own position, for a source-driver watermark.
    pub position: Option<Bytes>,
    /// The output epoch observed with a generic producer snapshot. Source-driver
    /// positions use `source_id`/`position` instead; the two scopes cannot mix.
    pub producer: Option<crate::GraphProducerIdentity>,
}

impl BootstrapWatermark {
    /// Returns the watermark of an output snapshot taken at `cursor`.
    pub fn from_output(cursor: &crate::OutputCursor) -> Self {
        Self {
            stream: cursor.producer().stream().clone(),
            source_id: None,
            sequence: cursor.sequence(),
            position: None,
            producer: Some(cursor.producer().clone()),
        }
    }

    /// Checks the watermark, as [`validate_bootstrap_watermark`] does.
    ///
    /// # Errors
    ///
    /// Returns an error for a watermark that mixes producer and source-driver
    /// positions or has an oversized position.
    pub fn validate(&self) -> anyhow::Result<()> {
        validate_bootstrap_watermark(
            &self.stream,
            self.source_id.as_ref(),
            self.position.as_deref(),
            self.producer.as_ref(),
        )
    }
}

/// Checks a watermark's parts: a producer watermark carries no source-driver
/// position, and a position fits the checkpoint limit.
///
/// # Errors
///
/// Returns an error for a watermark that mixes producer and source-driver
/// positions, an invalid producer, or an oversized position.
pub fn validate_bootstrap_watermark(
    stream: &StreamId,
    source_id: Option<&ComponentId>,
    position: Option<&[u8]>,
    producer: Option<&crate::GraphProducerIdentity>,
) -> anyhow::Result<()> {
    if let Some(producer) = producer {
        producer.validate()?;
        anyhow::ensure!(
            producer.stream() == stream && source_id.is_none() && position.is_none(),
            "output snapshot watermark mixes producer and source-driver positions"
        );
    }
    anyhow::ensure!(
        position.is_none_or(|position| position.len() <= crate::MAX_SOURCE_POSITION_BYTES),
        "bootstrap source position exceeds the supported checkpoint limit"
    );
    Ok(())
}

/// A bootstrap snapshot: its change stream and the watermarks it starts at.
pub struct BootstrapSnapshot {
    /// The snapshot's envelopes.
    pub changes: Pin<Box<dyn Stream<Item = anyhow::Result<ChangeEnvelope>> + Send>>,
    /// The source watermarks the snapshot starts at.
    pub watermarks: Vec<BootstrapWatermark>,
}

/// A provider's answer to preparing a bootstrap session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapPreparation {
    /// The provider is ready to serve.
    Ready,
    /// The provider must discard its volatile state and be prepared again before
    /// it can serve a fresh snapshot.
    RefreshVolatile,
    /// The provider's history no longer reaches the subscriber's position:
    /// the subscriber must reset ([`crate::FailureKind::ResetRequired`]).
    ResetRequired,
}
