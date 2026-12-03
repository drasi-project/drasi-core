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

//! Processing-time metadata: nanosecond timestamps recorded at each stage of
//! the Source → Query → Reaction pipeline. Envelopes carry it, and the
//! profiler reaction reports the elapsed times.

use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// Timestamps, in nanoseconds since the Unix epoch, recorded at each stage of
/// event processing.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProfilingMetadata {
    /// The time the external source assigned to the event, if any.
    pub source_ns: Option<u64>,
    /// The time the external source's reactivator started handling the event.
    pub reactivator_start_ns: Option<u64>,
    /// The time the external source's reactivator finished handling the event.
    pub reactivator_end_ns: Option<u64>,
    /// The time the source received the event.
    pub source_receive_ns: Option<u64>,
    /// The time the source sent the event on.
    pub source_send_ns: Option<u64>,
    /// The time the query received the event.
    pub query_receive_ns: Option<u64>,
    /// The time just before drasi-core processing started.
    pub query_core_call_ns: Option<u64>,
    /// The time drasi-core processing returned.
    pub query_core_return_ns: Option<u64>,
    /// The time the query sent the result.
    pub query_send_ns: Option<u64>,
    /// The time the reaction received the result.
    pub reaction_receive_ns: Option<u64>,
    /// The time the reaction finished processing the result.
    pub reaction_complete_ns: Option<u64>,
}

impl ProfilingMetadata {
    /// Returns profiling metadata with `source_receive_ns` set to now.
    pub fn new() -> Self {
        Self {
            source_receive_ns: Some(timestamp_ns()),
            ..Default::default()
        }
    }

    /// Returns the nanoseconds from source receive to query receive.
    pub fn elapsed_source_to_query(&self) -> Option<u64> {
        match (self.source_send_ns, self.query_receive_ns) {
            (Some(send), Some(receive)) => Some(receive.saturating_sub(send)),
            _ => None,
        }
    }

    /// Returns the nanoseconds spent in drasi-core query processing.
    pub fn elapsed_query_processing(&self) -> Option<u64> {
        match (self.query_core_call_ns, self.query_core_return_ns) {
            (Some(call), Some(ret)) => Some(ret.saturating_sub(call)),
            _ => None,
        }
    }

    /// Returns the nanoseconds from query send to reaction receive.
    pub fn elapsed_query_to_reaction(&self) -> Option<u64> {
        match (self.query_send_ns, self.reaction_receive_ns) {
            (Some(send), Some(receive)) => Some(receive.saturating_sub(send)),
            _ => None,
        }
    }

    /// Returns the nanoseconds spent in reaction processing.
    pub fn elapsed_reaction_processing(&self) -> Option<u64> {
        match (self.reaction_receive_ns, self.reaction_complete_ns) {
            (Some(receive), Some(complete)) => Some(complete.saturating_sub(receive)),
            _ => None,
        }
    }

    /// Returns the end-to-end nanoseconds, from source receive (or the source's
    /// own time) to reaction completion (or query send).
    pub fn elapsed_total(&self) -> Option<u64> {
        let start = self.source_receive_ns.or(self.source_ns)?;
        let end = self.reaction_complete_ns.or(self.query_send_ns)?;
        Some(end.saturating_sub(start))
    }

    /// Returns whether a source or query timestamp is recorded, which marks the
    /// event as profiled.
    pub fn is_enabled(&self) -> bool {
        self.source_receive_ns.is_some()
            || self.source_ns.is_some()
            || self.source_send_ns.is_some()
            || self.query_receive_ns.is_some()
    }

    /// Fills timestamps missing here from `other`, keeping existing values.
    pub fn merge(&mut self, other: &ProfilingMetadata) {
        if self.source_ns.is_none() {
            self.source_ns = other.source_ns;
        }
        if self.reactivator_start_ns.is_none() {
            self.reactivator_start_ns = other.reactivator_start_ns;
        }
        if self.reactivator_end_ns.is_none() {
            self.reactivator_end_ns = other.reactivator_end_ns;
        }
        if self.source_receive_ns.is_none() {
            self.source_receive_ns = other.source_receive_ns;
        }
        if self.source_send_ns.is_none() {
            self.source_send_ns = other.source_send_ns;
        }
        if self.query_receive_ns.is_none() {
            self.query_receive_ns = other.query_receive_ns;
        }
        if self.query_core_call_ns.is_none() {
            self.query_core_call_ns = other.query_core_call_ns;
        }
        if self.query_core_return_ns.is_none() {
            self.query_core_return_ns = other.query_core_return_ns;
        }
        if self.query_send_ns.is_none() {
            self.query_send_ns = other.query_send_ns;
        }
        if self.reaction_receive_ns.is_none() {
            self.reaction_receive_ns = other.reaction_receive_ns;
        }
        if self.reaction_complete_ns.is_none() {
            self.reaction_complete_ns = other.reaction_complete_ns;
        }
    }
}

/// Returns the current time in nanoseconds since the Unix epoch.
pub fn timestamp_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or_else(|e| {
            log::warn!("System time before UNIX epoch in profiling: {e:?}, using 0");
            0 // Use 0 for profiling when system time is invalid
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_metadata_records_the_source_receive_time() {
        let metadata = ProfilingMetadata::new();
        assert!(metadata.source_receive_ns.is_some());
        assert!(metadata.source_ns.is_none());
    }

    #[test]
    fn elapsed_times_are_stage_differences() {
        let metadata = ProfilingMetadata {
            source_receive_ns: Some(1000),
            source_send_ns: Some(2000),
            query_receive_ns: Some(3000),
            query_core_call_ns: Some(3500),
            query_core_return_ns: Some(5500),
            query_send_ns: Some(6000),
            reaction_receive_ns: Some(7000),
            reaction_complete_ns: Some(8000),
            ..Default::default()
        };
        assert_eq!(metadata.elapsed_source_to_query(), Some(1000));
        assert_eq!(metadata.elapsed_query_processing(), Some(2000));
        assert_eq!(metadata.elapsed_query_to_reaction(), Some(1000));
        assert_eq!(metadata.elapsed_reaction_processing(), Some(1000));
        assert_eq!(metadata.elapsed_total(), Some(7000));
    }

    #[test]
    fn elapsed_times_need_both_timestamps() {
        let metadata = ProfilingMetadata::default();
        assert_eq!(metadata.elapsed_source_to_query(), None);
        assert_eq!(metadata.elapsed_query_processing(), None);
        assert_eq!(metadata.elapsed_query_to_reaction(), None);
        assert_eq!(metadata.elapsed_reaction_processing(), None);
        assert_eq!(metadata.elapsed_total(), None);
    }

    #[test]
    fn enabled_when_a_source_timestamp_is_present() {
        let mut metadata = ProfilingMetadata::default();
        assert!(!metadata.is_enabled());
        metadata.source_receive_ns = Some(1000);
        assert!(metadata.is_enabled());
    }

    #[test]
    fn merge_keeps_existing_timestamps() {
        let mut metadata = ProfilingMetadata {
            source_receive_ns: Some(1000),
            source_send_ns: Some(2000),
            ..Default::default()
        };
        metadata.merge(&ProfilingMetadata {
            query_receive_ns: Some(3000),
            query_send_ns: Some(4000),
            source_send_ns: Some(9999),
            ..Default::default()
        });
        assert_eq!(metadata.source_receive_ns, Some(1000));
        assert_eq!(metadata.source_send_ns, Some(2000));
        assert_eq!(metadata.query_receive_ns, Some(3000));
        assert_eq!(metadata.query_send_ns, Some(4000));
    }

    #[test]
    fn timestamps_increase() {
        let first = timestamp_ns();
        std::thread::sleep(std::time::Duration::from_millis(1));
        assert!(timestamp_ns() > first);
    }
}
