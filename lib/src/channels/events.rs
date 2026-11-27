// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use drasi_core::models::SourceChange;
use drasi_core_types::ComponentId;
use serde::{Deserialize, Serialize};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};

pub use crate::component_events::*;

pub use crate::computation::v1::ordered_heap::OrderingStream;

/// Timestamp and producer ordering facts used by the priority queue.
pub trait Timestamped {
    fn timestamp(&self) -> chrono::DateTime<chrono::Utc>;

    /// Logical producer identity and sequence. Timestamp merging may compare
    /// stream heads, but must not move a later sequence ahead of its own head.
    fn ordering_stream(&self) -> Option<(OrderingStream, u64)> {
        None
    }

    /// Optional query-local source rank and authoritative source sequence.
    /// Event types without a ranked source retain FIFO timestamp ties.
    fn ordering_tie_breaker(&self) -> Option<(usize, u64)> {
        None
    }
}

/// A source change event with metadata for dispatching to queries.
#[derive(Debug, Clone)]
pub struct SourceChangeEvent {
    pub source_id: ComponentId,
    pub change: SourceChange,
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// WAL-assigned sequence number, if durability is enabled for this source.
    pub sequence: Option<u64>,
}

pub use drasi_computation_contracts::exchange::{
    ControlOperation, SourceControl, SourceEvent, SourceEventParts, SourceEventWrapper,
};

// Implement Timestamped for SourceEventWrapper for use in generic priority queue
impl Timestamped for SourceEventWrapper {
    fn timestamp(&self) -> chrono::DateTime<chrono::Utc> {
        self.timestamp
    }
    fn ordering_stream(&self) -> Option<(OrderingStream, u64)> {
        Some((
            if matches!(self.event, SourceEvent::Control(SourceControl::FuturesDue)) {
                OrderingStream::Scheduled
            } else {
                OrderingStream::Component(self.source_id.clone())
            },
            self.sequence,
        ))
    }
}

/// Arc-wrapped SourceEventWrapper for zero-copy distribution
pub type ArcSourceEvent = Arc<SourceEventWrapper>;

/// Bootstrap event wrapper for dedicated bootstrap channels
#[derive(Debug, Clone)]
pub struct BootstrapEvent {
    pub source_id: ComponentId,
    pub change: SourceChange,
    pub timestamp: chrono::DateTime<chrono::Utc>,
    pub sequence: u64,
}

/// Subscription request from Query to Source
#[derive(Debug, Clone)]
pub struct SubscriptionRequest {
    pub query_id: ComponentId,
    pub source_id: ComponentId,
    pub enable_bootstrap: bool,
    pub node_labels: Vec<String>,
    pub relation_labels: Vec<String>,
}

/// Subscription response from Source to Query
pub struct SubscriptionResponse {
    pub query_id: ComponentId,
    pub source_id: ComponentId,
    pub receiver: Box<dyn super::ChangeReceiver<SourceEventWrapper>>,
    pub bootstrap_receiver: Option<BootstrapEventReceiver>,
    /// Shared handle for the query to report its last durably-processed sequence position.
    /// Created by replay-capable sources when `request_position_handle` is true.
    /// The query writes to this atomically after each commit; the source reads the
    /// minimum across all subscribers to advance its upstream cursor.
    /// Sources should initialize this to `u64::MAX` (meaning "no position confirmed yet").
    pub position_handle: Option<Arc<AtomicU64>>,
    /// Receives the `BootstrapResult` after bootstrap completes, carrying the
    /// optional `source_position` snapshot boundary for the bootstrap-to-streaming
    /// transition. `None` when bootstrap is not active or for FFI/plugin sources.
    pub bootstrap_result_receiver:
        Option<tokio::sync::oneshot::Receiver<anyhow::Result<crate::bootstrap::BootstrapResult>>>,
}

pub use crate::query_results::QuerySubscriptionResponse;

pub use drasi_computation_contracts::exchange::{QueryResult, ResultDiff};

// Implement Timestamped for QueryResult for use in generic priority queue
impl Timestamped for QueryResult {
    fn timestamp(&self) -> chrono::DateTime<chrono::Utc> {
        self.timestamp
    }
    fn ordering_stream(&self) -> Option<(OrderingStream, u64)> {
        Some((
            OrderingStream::Component(self.query_id.clone()),
            self.sequence,
        ))
    }
}

/// Arc-wrapped QueryResult for zero-copy distribution
pub type ArcQueryResult = Arc<QueryResult>;

/// Control messages for component lifecycle management.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlMessage {
    Start(ComponentId),
    Stop(ComponentId),
    Status(ComponentId),
    Shutdown,
}

pub type ControlMessageReceiver = mpsc::Receiver<ControlMessage>;
pub type ControlMessageSender = mpsc::Sender<ControlMessage>;

// Broadcast channel types for zero-copy event distribution
pub type SourceBroadcastSender = broadcast::Sender<ArcSourceEvent>;
pub type SourceBroadcastReceiver = broadcast::Receiver<ArcSourceEvent>;

// Broadcast channel types for zero-copy query result distribution
pub type QueryResultBroadcastSender = broadcast::Sender<ArcQueryResult>;
pub type QueryResultBroadcastReceiver = broadcast::Receiver<ArcQueryResult>;

// Bootstrap channel types for dedicated bootstrap data delivery
pub type BootstrapEventSender = mpsc::Sender<BootstrapEvent>;
pub type BootstrapEventReceiver = mpsc::Receiver<BootstrapEvent>;

/// Control signals for coordination
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlSignal {
    /// Query has entered running state
    Running { query_id: ComponentId },
    /// Query has stopped
    Stopped { query_id: ComponentId },
    /// Query has been deleted
    Deleted { query_id: ComponentId },
}

/// Wrapper for control signals with metadata
#[derive(Debug, Clone)]
pub struct ControlSignalWrapper {
    pub signal: ControlSignal,
    pub timestamp: chrono::DateTime<chrono::Utc>,
    pub sequence_number: Option<u64>,
}

impl ControlSignalWrapper {
    pub fn new(signal: ControlSignal) -> Self {
        Self {
            signal,
            timestamp: chrono::Utc::now(),
            sequence_number: None,
        }
    }

    pub fn with_sequence(signal: ControlSignal, sequence_number: u64) -> Self {
        Self {
            signal,
            timestamp: chrono::Utc::now(),
            sequence_number: Some(sequence_number),
        }
    }
}

pub type ControlSignalReceiver = mpsc::Receiver<ControlSignalWrapper>;
pub type ControlSignalSender = mpsc::Sender<ControlSignalWrapper>;

pub struct EventChannels {
    pub _control_tx: ControlMessageSender,
    pub control_signal_tx: ControlSignalSender,
}

pub struct EventReceivers {
    pub _control_rx: ControlMessageReceiver,
    pub control_signal_rx: ControlSignalReceiver,
}

impl EventChannels {
    pub fn new() -> (Self, EventReceivers) {
        let (control_tx, control_rx) = mpsc::channel(100);
        let (control_signal_tx, control_signal_rx) = mpsc::channel(100);

        let channels = Self {
            _control_tx: control_tx,
            control_signal_tx,
        };

        let receivers = EventReceivers {
            _control_rx: control_rx,
            control_signal_rx,
        };

        (channels, receivers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiling::ProfilingMetadata;
    use bytes::Bytes;
    use drasi_core::models::{Element, ElementMetadata, ElementReference, SourceChange};

    fn create_test_source_change() -> SourceChange {
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("TestSource", "test-node-1"),
                labels: vec!["TestLabel".into()].into(),
                effective_from: 1000,
            },
            properties: Default::default(),
        };
        SourceChange::Insert { element }
    }

    #[test]
    fn test_source_event_wrapper_into_parts() {
        let change = create_test_source_change();
        let timestamp = chrono::DateTime::from_timestamp_millis(1_700_000_000_123).unwrap();
        let profiling = ProfilingMetadata {
            source_ns: Some(10),
            source_receive_ns: Some(20),
            source_send_ns: Some(30),
            ..Default::default()
        };
        let mut wrapper = SourceEventWrapper::with_sequence(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            SourceEvent::Change(change.clone()),
            timestamp,
            42,
            Some(profiling.clone()),
        );
        let source_position = Bytes::from_static(b"offset-42");
        wrapper.set_source_position(source_position.clone());
        let parts = wrapper.into_parts();

        assert_eq!(
            parts.source_id,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID")
        );
        assert_eq!(parts.event, SourceEvent::Change(change));
        assert_eq!(parts.timestamp, timestamp);
        assert_eq!(parts.profiling, Some(profiling));
        assert_eq!(parts.sequence, 42);
        assert_eq!(parts.source_position, Some(source_position));
    }

    fn stamped(source_id: drasi_core_types::ComponentId, sequence: u64) -> SourceEventWrapper {
        SourceEventWrapper::new(
            source_id,
            SourceEvent::Change(create_test_source_change()),
            chrono::Utc::now(),
            sequence,
        )
    }

    #[test]
    fn test_stamped_event_into_parts() {
        let event = stamped(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            7,
        );

        let parts = event.into_parts();

        assert_eq!(
            parts.source_id,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID")
        );
        assert!(matches!(parts.event, SourceEvent::Change(_)));
        assert!(parts.profiling.is_none());
        assert_eq!(parts.sequence, 7);
    }

    #[test]
    fn test_try_unwrap_arc_sole_owner() {
        let arc = Arc::new(stamped(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            1,
        ));

        // With sole ownership, try_unwrap_arc should succeed
        let result = SourceEventWrapper::try_unwrap_arc(arc);
        assert!(result.is_ok());

        let parts = result.unwrap();
        assert_eq!(
            parts.source_id,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID")
        );
        assert!(matches!(parts.event, SourceEvent::Change(_)));
    }

    #[test]
    fn test_try_unwrap_arc_shared() {
        let arc = Arc::new(stamped(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            1,
        ));
        let _arc2 = arc.clone(); // Create another reference

        // With shared ownership, try_unwrap_arc should fail and return the Arc
        let result = SourceEventWrapper::try_unwrap_arc(arc);
        assert!(result.is_err());

        // The returned Arc should still be valid
        let returned_arc = result.unwrap_err();
        assert_eq!(
            returned_arc.source_id,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID")
        );
    }

    #[test]
    fn test_zero_copy_extraction_path() {
        // Simulate the zero-copy extraction path used in query processing
        let arc = Arc::new(stamped(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            3,
        ));

        // This is the zero-copy path - when we have sole ownership
        let parts = match SourceEventWrapper::try_unwrap_arc(arc) {
            Ok(parts) => parts,
            Err(arc) => {
                // Fallback to cloning (would be needed in broadcast mode)
                SourceEventParts {
                    source_id: arc.source_id.clone(),
                    event: arc.event.clone(),
                    timestamp: arc.timestamp,
                    profiling: arc.profiling.clone(),
                    sequence: arc.sequence,
                    source_position: arc.source_position.clone(),
                }
            }
        };

        // Extract SourceChange from owned event (no clone!)
        let source_change = match parts.event {
            SourceEvent::Change(change) => Some(change),
            _ => None,
        };

        assert_eq!(
            parts.source_id,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID")
        );
        assert!(source_change.is_some());
    }

    #[test]
    fn test_constructor_preserves_sequence() {
        let event = SourceEventWrapper::new(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            SourceEvent::Change(create_test_source_change()),
            chrono::Utc::now(),
            42,
        );
        assert_eq!(event.sequence, 42);
        assert!(event.profiling.is_none());

        let parts = event.into_parts();
        assert_eq!(parts.sequence, 42);
    }

    #[test]
    fn test_wrapper_has_no_source_position_by_default() {
        let wrapper = SourceEventWrapper::new(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            SourceEvent::Change(create_test_source_change()),
            chrono::Utc::now(),
            1,
        );
        assert_eq!(wrapper.sequence, 1);
        assert!(wrapper.source_position.is_none());
    }

    #[test]
    fn test_profiled_wrapper_preserves_sequence_and_position() {
        let mut profiling = ProfilingMetadata::new();
        profiling.source_send_ns = Some(123);
        let wrapper = SourceEventWrapper::with_profiling(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000001d")
                .expect("fixture UUID"),
            SourceEvent::Change(create_test_source_change()),
            chrono::Utc::now(),
            profiling,
            42,
        )
        .with_source_position(Bytes::from_static(b"position"));

        let parts = wrapper.into_parts();
        assert_eq!(parts.sequence, 42);
        assert_eq!(parts.source_position, Some(Bytes::from_static(b"position")));
        assert_eq!(parts.profiling.unwrap().source_send_ns, Some(123));
    }

    #[test]
    fn test_subscription_response_with_position_handle() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;

        let handle = Arc::new(AtomicU64::new(u64::MAX));
        assert_eq!(handle.load(Ordering::Relaxed), u64::MAX);

        // Verify the handle can be cloned and read (simulates source reading query's position)
        let handle_clone = handle.clone();
        handle.store(500, Ordering::Relaxed);
        assert_eq!(handle_clone.load(Ordering::Relaxed), 500);
    }

    #[test]
    fn test_subscription_settings_with_resume_from() {
        use std::collections::HashSet;
        let position_bytes = Bytes::from_static(&[0x01, 0x02, 0x03, 0x04]);
        let settings = crate::config::SourceSubscriptionSettings {
            source_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-00000000001d",
            )
            .expect("fixture UUID"),
            enable_bootstrap: false,
            query_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-000000000050",
            )
            .expect("fixture UUID"),
            nodes: HashSet::new(),
            relations: HashSet::new(),
            resume_from: Some(position_bytes.clone()),
            resume_sequence: None,
            request_position_handle: true,
        };
        assert_eq!(settings.resume_from, Some(position_bytes));
        assert!(settings.request_position_handle);
    }
}
