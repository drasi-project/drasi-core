// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

pub(crate) mod session;
pub(crate) mod snapshot_consumer;

use crate::{ChangeEnvelope, ComponentId, StreamId};
use async_trait::async_trait;
use bytes::Bytes;
use drasi_core_types::interface::StorageDurability;
use futures_core::Stream;
use std::pin::Pin;
pub const MAX_BOOTSTRAP_STATE_BYTES: usize = 65536;
pub const BOOTSTRAP_STATE_CHECKPOINT: &str = "\0computation:query-bootstrap-state:v1";
pub const BOOTSTRAP_COMPLETE_CHECKPOINT: &str = "\0computation:processing-bootstrap-complete:v1";

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapStatus {
    pub configured: bool,
    pub complete: bool,
    pub reset_allowed: bool,
}

#[derive(Default)]
pub struct BootstrapCompletion {
    pub watermarks: Vec<BootstrapWatermark>,
    pub state: Option<Bytes>,
}

/// Bounded connector handover metadata in the query's own transaction domain.
/// Writes finish before external initialization effects may begin. State survives
/// an explicit query reset, so a connector can identify its unfinished resources.
/// Query deprovisioning removes it. The provider must not retain this borrowed service.
#[async_trait]
pub trait BootstrapState: Send + Sync {
    fn durability(&self) -> StorageDurability;
    async fn read(&self) -> anyhow::Result<Option<Bytes>>;
    async fn write(&self, state: Bytes) -> anyhow::Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootstrapWatermark {
    pub stream: StreamId,
    pub source_id: Option<ComponentId>,
    pub sequence: u64,
    pub position: Option<Bytes>,
    /// The output epoch observed with a generic producer snapshot. Source-driver
    /// positions use `source_id`/`position` instead; the two scopes cannot mix.
    pub producer: Option<crate::GraphProducerIdentity>,
}

impl BootstrapWatermark {
    pub fn from_output(cursor: &crate::OutputCursor) -> Self {
        Self {
            stream: cursor.producer().stream().clone(),
            source_id: None,
            sequence: cursor.sequence(),
            position: None,
            producer: Some(cursor.producer().clone()),
        }
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        validate_bootstrap_watermark(
            &self.stream,
            self.source_id.as_ref(),
            self.position.as_deref(),
            self.producer.as_ref(),
        )
    }
}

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

pub struct BootstrapSnapshot {
    pub changes: Pin<Box<dyn Stream<Item = anyhow::Result<ChangeEnvelope>> + Send>>,
    pub watermarks: Vec<BootstrapWatermark>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootstrapPreparation {
    Ready,
    RefreshVolatile,
    /// The provider's history no longer reaches the subscriber's position:
    /// the subscriber must reset ([`crate::FailureKind::ResetRequired`]).
    ResetRequired,
}
