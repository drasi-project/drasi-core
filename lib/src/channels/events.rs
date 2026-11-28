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

pub use crate::component_events::*;

pub use drasi_computation_contracts::exchange::{
    ControlOperation, SourceControl, SourceEvent, SourceEventParts, SourceEventWrapper,
};

pub use crate::query_results::QuerySubscriptionResponse;

pub use drasi_computation_contracts::exchange::{QueryResult, ResultDiff};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiling::ProfilingMetadata;
    use bytes::Bytes;
    use drasi_core::models::{Element, ElementMetadata, ElementReference, SourceChange};
    use std::sync::Arc;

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
}
