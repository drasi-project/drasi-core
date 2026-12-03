// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared source/query exchange data; no subscription or component ownership.

use crate::profiling::ProfilingMetadata;
use crate::{ComponentId, ComponentName};
use bytes::Bytes;
use drasi_core_types::models::SourceChange;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};

/// A control event from a source, for query coordination.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum SourceControl {
    /// A query subscription changed.
    Subscription {
        /// The subscribing query.
        query_id: ComponentId,
        /// Platform query-container instance, not a component identity.
        query_instance_id: String,
        /// The node labels the query reads.
        node_labels: Vec<String>,
        /// The relation labels the query reads.
        rel_labels: Vec<String>,
        /// Whether the subscription is added, changed or removed.
        operation: ControlOperation,
    },
    /// One or more scheduled future evaluations are due.
    FuturesDue,
}

/// How a query subscription changed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ControlOperation {
    /// Added.
    Insert,
    /// Changed.
    Update,
    /// Removed.
    Delete,
}

/// A source event: a data change or a control event.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum SourceEvent {
    /// A data change.
    Change(SourceChange),
    /// A control event for query coordination.
    Control(SourceControl),
}

/// Source event envelope with a required source-local sequence number.
///
/// Sources supply their own monotonically increasing sequence. The type guarantees that a sequence
/// is present, not that its value was assigned by the framework.
///
#[derive(Debug, Clone)]
pub struct SourceEventWrapper {
    /// The source that produced the event.
    pub source_id: ComponentId,
    /// The change or control event.
    pub event: SourceEvent,
    /// When the source produced the event.
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Optional profiling metadata for performance tracking.
    pub profiling: Option<ProfilingMetadata>,
    /// Opaque source position bytes for stream resumption on restart.
    /// Only the source can interpret these bytes — the framework persists
    /// them with the subscriber's progress and the source reads them back on
    /// restart. `None` for volatile sources that don't support replay.
    pub source_position: Option<Bytes>,
    /// Source-local sequence used for watermarks, gap detection, and dedup.
    /// Live events must be dispatched in increasing sequence order, starting
    /// at one. Replay preserves the original sequence.
    pub sequence: u64,
}

impl SourceEventWrapper {
    /// Returns an event with an explicit sequence and without profiling.
    pub fn new(
        source_id: ComponentId,
        event: SourceEvent,
        timestamp: chrono::DateTime<chrono::Utc>,
        sequence: u64,
    ) -> Self {
        Self {
            source_id,
            event,
            timestamp,
            profiling: None,
            source_position: None,
            sequence,
        }
    }

    /// Returns an event with an explicit sequence and profiling metadata.
    pub fn with_profiling(
        source_id: ComponentId,
        event: SourceEvent,
        timestamp: chrono::DateTime<chrono::Utc>,
        profiling: ProfilingMetadata,
        sequence: u64,
    ) -> Self {
        Self {
            source_id,
            event,
            timestamp,
            profiling: Some(profiling),
            source_position: None,
            sequence,
        }
    }

    /// Returns an event with a required sequence and optional profiling metadata.
    pub fn with_sequence(
        source_id: ComponentId,
        event: SourceEvent,
        timestamp: chrono::DateTime<chrono::Utc>,
        sequence: u64,
        profiling: Option<ProfilingMetadata>,
    ) -> Self {
        Self {
            profiling,
            ..Self::new(source_id, event, timestamp, sequence)
        }
    }

    /// Returns the event with opaque source position bytes for stream
    /// resumption.
    #[must_use]
    pub fn with_source_position(mut self, position: Bytes) -> Self {
        self.source_position = Some(position);
        self
    }

    /// Sets the opaque source position bytes for stream resumption in place.
    pub fn set_source_position(&mut self, position: Bytes) {
        self.source_position = Some(position);
    }
}

/// Decomposed parts of a [`SourceEventWrapper`], returned by
/// [`SourceEventWrapper::into_parts()`].
///
/// Using a named struct instead of a tuple makes call sites resilient to
/// field reordering and easier to evolve with new fields.
#[derive(Debug)]
pub struct SourceEventParts {
    /// The source that produced the event.
    pub source_id: ComponentId,
    /// The change or control event.
    pub event: SourceEvent,
    /// When the source produced the event.
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Profiling timestamps, if recorded.
    pub profiling: Option<ProfilingMetadata>,
    /// The source-local sequence.
    pub sequence: u64,
    /// The opaque source position, if any.
    pub source_position: Option<Bytes>,
}

impl SourceEventWrapper {
    /// Returns the event's components as a named struct, consuming it.
    pub fn into_parts(self) -> SourceEventParts {
        SourceEventParts {
            source_id: self.source_id,
            event: self.event,
            timestamp: self.timestamp,
            profiling: self.profiling,
            sequence: self.sequence,
            source_position: self.source_position,
        }
    }

    /// Extracts the components of a shared event without cloning when this is
    /// its only owner.
    ///
    /// # Errors
    ///
    /// Returns the `Arc` back when the event is shared.
    pub fn try_unwrap_arc(arc_self: Arc<Self>) -> Result<SourceEventParts, Arc<Self>> {
        Arc::try_unwrap(arc_self).map(|event| event.into_parts())
    }
}

/// Typed result diff emitted by continuous queries.
///
/// Each non-`Noop` variant carries a `row_signature` stamped by the core engine:
/// the path-solver binding hash for non-aggregating rows, and the grouping-key hash
/// for aggregations. Downstream consumers use it as the row identity in place of
/// JSON-equality matching.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum ResultDiff {
    /// A row was added.
    #[serde(rename = "ADD")]
    Add {
        /// The added row.
        data: serde_json::Value,
        /// The row's identity.
        #[serde(default)]
        row_signature: u64,
    },
    /// A row was removed.
    #[serde(rename = "DELETE")]
    Delete {
        /// The removed row.
        data: serde_json::Value,
        /// The row's identity.
        #[serde(default)]
        row_signature: u64,
    },
    /// A row changed.
    #[serde(rename = "UPDATE")]
    Update {
        /// The row after the change.
        data: serde_json::Value,
        /// The row before the change.
        before: serde_json::Value,
        /// The row after the change.
        after: serde_json::Value,
        /// The grouping keys of an aggregated row, if any.
        #[serde(skip_serializing_if = "Option::is_none")]
        grouping_keys: Option<Vec<String>>,
        /// The row's identity.
        #[serde(default)]
        row_signature: u64,
    },
    /// An aggregated row changed.
    #[serde(rename = "aggregation")]
    Aggregation {
        /// The aggregated row before the change, if it existed.
        before: Option<serde_json::Value>,
        /// The aggregated row after the change.
        after: serde_json::Value,
        /// The grouping key's identity.
        #[serde(default)]
        row_signature: u64,
    },
    /// Nothing changed.
    #[serde(rename = "noop")]
    Noop,
}

/// Result emitted by a continuous query when data changes.
///
/// Contains the diff (added, updated, deleted rows) plus metadata and
/// optional profiling information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult {
    /// The query that produced the result.
    pub query_id: ComponentId,
    /// Current graph-owned name, when attached by a host with name authority.
    #[serde(default)]
    pub query_name: Option<ComponentName>,
    /// Configured presentation route; never a query identity or checkpoint key.
    #[serde(default)]
    pub input_alias: Option<String>,
    /// Monotonic per-query sequence number identifying this emission.
    /// Reactions persist this in their checkpoint, the outbox is keyed by it,
    /// and the bootstrap APIs return it as `as_of_sequence`.
    #[serde(default)]
    pub sequence: u64,
    /// When the result was produced.
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// The row changes.
    pub results: Vec<ResultDiff>,
    /// Additional named values attached to the result.
    pub metadata: HashMap<String, serde_json::Value>,
    /// Optional profiling metadata for performance tracking.
    pub profiling: Option<ProfilingMetadata>,
}

impl QueryResult {
    /// Creates a new QueryResult without profiling
    pub fn new(
        query_id: ComponentId,
        sequence: u64,
        timestamp: chrono::DateTime<chrono::Utc>,
        results: Vec<ResultDiff>,
        metadata: HashMap<String, serde_json::Value>,
    ) -> Self {
        Self {
            query_id,
            query_name: None,
            input_alias: None,
            sequence,
            timestamp,
            results,
            metadata,
            profiling: None,
        }
    }

    /// Creates a new QueryResult with profiling metadata
    pub fn with_profiling(
        query_id: ComponentId,
        sequence: u64,
        timestamp: chrono::DateTime<chrono::Utc>,
        results: Vec<ResultDiff>,
        metadata: HashMap<String, serde_json::Value>,
        profiling: ProfilingMetadata,
    ) -> Self {
        Self {
            query_id,
            query_name: None,
            input_alias: None,
            sequence,
            timestamp,
            results,
            metadata,
            profiling: Some(profiling),
        }
    }
}
