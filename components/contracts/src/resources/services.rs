// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Settings of the delivery, output-snapshot and time-merge storage entries.

use std::num::NonZeroUsize;

use drasi_core_types::interface::FailureMode;
use serde::{Deserialize, Serialize};

use crate::data::{ComponentId, PortId, ResourceId};
use crate::ImplementationIdentity;

/// Delivery tracking settings. The tracking store is the entry's single
/// resource dependency, of role `IndexBackend`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DeliveryReaction {
    /// The failure the delivery ledger must survive.
    #[cfg_attr(feature = "schema", schemars(with = "super::FailureModeSchema"))]
    pub failure_scope: FailureMode,
    /// The most delivery streams tracked.
    pub max_streams: NonZeroUsize,
    /// The most receipts kept per stream.
    pub receipts_per_stream: NonZeroUsize,
}

fn snapshot_timeout_ms() -> u64 {
    300_000
}

fn snapshot_max_readers() -> usize {
    16
}

/// One allow-listed output: a component and, optionally, one of its output
/// ports. An omitted port selects the component's primary output when a read
/// is opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OutputSnapshotSelector {
    /// The component whose output may be read.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub component: ComponentId,
    /// The output port; the primary output when omitted.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub port: Option<PortId>,
}

/// An immutable allow-list and limits for output-snapshot reads. It declares
/// no dependency: the reader combines it with the constructing graph's actual
/// output catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OutputSnapshots {
    /// The outputs that may be read.
    pub outputs: Vec<OutputSnapshotSelector>,
    /// How long one read may take, in milliseconds (default 300000).
    #[serde(default = "snapshot_timeout_ms")]
    pub timeout_ms: u64,
    /// The most concurrent readers (default 16).
    #[serde(default = "snapshot_max_readers")]
    pub max_readers: usize,
}

/// The kind of the standard time merge storage, which a definition's
/// `sourceTimeMergeStorage` entries name and the Host SDK provides.
pub const SOURCE_TIME_MERGE_STORAGE: &str = "drasi.host/source-time-merge-storage";

/// One time merge's independent persistent buffer. Its store, `indexes`, is
/// the entry's single resource dependency, of role `IndexBackend`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SourceTimeMergeStorage {
    /// The storage implementation the host must provide.
    pub implementation: ImplementationIdentity,
    /// The storage's configuration version.
    pub configuration_version: u32,
    /// The merger that owns the buffer.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub component: ComponentId,
    /// The store the buffer is kept in.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub indexes: ResourceId,
}
