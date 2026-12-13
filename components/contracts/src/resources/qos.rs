// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! QoS channel settings and their recovery options.

use std::num::NonZeroUsize;

use drasi_core_types::interface::FailureMode;
use serde::{Deserialize, Serialize};

use crate::data::{ComponentId, StreamId};

/// The default journal entry size limit, in bytes: 64 MiB.
pub const DEFAULT_MAX_ENTRY_BYTES: NonZeroUsize = match NonZeroUsize::new(64 * 1024 * 1024) {
    Some(bytes) => bytes,
    None => NonZeroUsize::MIN,
};

/// What a QoS channel does when its retained history is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum QosRetention {
    /// Refuse new input until subscribers acknowledge.
    Backpressure,
    /// Drop the oldest input; lagging subscribers detect the gap.
    PruneOldest,
}

/// One producer stream and its retention settings. Subscribers are not part
/// of the channel: each edge's pipe names its own subscriber.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct QosChannelSettings {
    /// The producer stream the channel carries.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub stream: StreamId,
    /// The number of entries the channel retains.
    pub capacity: NonZeroUsize,
    /// Whether the channel is journaled in a durable store.
    pub durable: bool,
    /// What the channel does when it is full.
    pub retention: QosRetention,
    /// The largest journal entry, in bytes (default
    /// [`DEFAULT_MAX_ENTRY_BYTES`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entry_bytes: Option<NonZeroUsize>,
}

impl QosChannelSettings {
    /// The journal entry size limit, with its default applied.
    pub fn entry_byte_limit(&self) -> NonZeroUsize {
        self.max_entry_bytes.unwrap_or(DEFAULT_MAX_ENTRY_BYTES)
    }
}

/// A QoS channel's recovery: client admission for a source, or output replay
/// receipts for a producer. The construction scope and graph come from the
/// owning instance during resolution, never from the entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum QosRecovery {
    /// Client admission with bounded retry receipts.
    Admission {
        /// The admitting source.
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        component: ComponentId,
        /// The failure the journal must survive.
        #[cfg_attr(feature = "schema", schemars(with = "super::FailureModeSchema"))]
        failure_scope: FailureMode,
        /// The most producers with retained sessions.
        max_producers: NonZeroUsize,
        /// The most retry receipts kept per producer.
        receipts_per_producer: NonZeroUsize,
    },
    /// Output replay receipts.
    Replay {
        /// The failure the journal must survive.
        #[cfg_attr(feature = "schema", schemars(with = "super::FailureModeSchema"))]
        failure_scope: FailureMode,
        /// The most replay receipts kept.
        receipt_capacity: NonZeroUsize,
    },
}

/// A QoS journal constructed from its declared shared storage group, never
/// another open of the group's backing storage. The group is the entry's
/// single resource dependency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SharedQos {
    /// The channel's stream and retention settings.
    pub channel: QosChannelSettings,
    /// The channel's output replay receipts.
    pub recovery: QosRecovery,
}
