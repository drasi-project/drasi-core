// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

/// Transient queue metadata. Neither field changes the payload's wire format.
pub use crate::query_results::ChangeMessage;

impl<T: super::Timestamped> super::Timestamped for ChangeMessage<T> {
    fn timestamp(&self) -> chrono::DateTime<chrono::Utc> {
        self.payload.timestamp()
    }

    fn ordering_stream(&self) -> Option<(super::events::OrderingStream, u64)> {
        self.payload.ordering_stream()
    }

    fn ordering_tie_breaker(&self) -> Option<(usize, u64)> {
        self.payload.ordering_tie_breaker()
    }
}
