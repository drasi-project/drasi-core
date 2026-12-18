// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! The observation clock that stamps every element's `effective_from`.
//!
//! Queries order changes to one element by event time and skip a change
//! older than the version they hold. Stamping every element with the moment
//! this process observed the object's state therefore lets a snapshot and the
//! live stream overlap safely: a live change observed before a snapshot read
//! the same object is older than the snapshot's record and is skipped, and a
//! change observed afterwards applies. The clock never runs backwards within
//! the process, so a wall-clock step cannot make a newer observation look
//! older.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static HIGH_WATER: AtomicU64 = AtomicU64::new(0);

/// Milliseconds since the Unix epoch, never less than any earlier result.
pub fn observed_at() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    let previous = HIGH_WATER.fetch_max(now, Ordering::AcqRel);
    previous.max(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observations_are_monotonic_milliseconds() {
        let first = observed_at();
        let second = observed_at();
        assert!(second >= first);
        assert!(drasi_plugin_sdk::types::models::validate_effective_from(second).is_ok());
        assert!(first > 1_700_000_000_000, "milliseconds since the epoch");
    }
}
