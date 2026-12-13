// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The incarnations the graph assigns to its components' output numberings.
//!
//! An incarnation is the time, in microseconds since the Unix epoch, at which
//! a numbering began. The graph assigns one to an output when a component
//! object first starts, never at or below the floor recorded for that output
//! (by a persistent channel it writes to) and never at or below one assigned
//! before in this process, so two starts in the same clock tick, or a clock
//! behind the floor, still give a higher one. Each assignment reserves the
//! [`drasi_contracts::INCARNATION_BLOCK`] above it for the object's own later
//! numberings.

use std::sync::atomic::{AtomicU64, Ordering};

/// The highest incarnation assigned or reserved in this process.
static LAST: AtomicU64 = AtomicU64::new(0);

/// An incarnation for a numbering that begins now, above `floor`.
pub(crate) fn assign(floor: u64) -> u64 {
    assign_at(drasi_contracts::incarnation_clock(), floor)
}

fn assign_at(now: u64, floor: u64) -> u64 {
    let mut last = LAST.load(Ordering::Acquire);
    loop {
        let next = drasi_contracts::next_incarnation(now, floor.max(last));
        let reserved = next.saturating_add(drasi_contracts::INCARNATION_BLOCK - 1);
        match LAST.compare_exchange_weak(last, reserved, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return next,
            Err(current) => last = current,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignments_follow_the_clock_and_stay_above_every_floor() {
        let now = drasi_contracts::incarnation_clock();
        let first = assign_at(now, 0);
        assert!(first >= now);
        // Two starts in the same tick get increasing incarnations, each with
        // its block reserved.
        let second = assign_at(now, 0);
        assert!(second >= first + drasi_contracts::INCARNATION_BLOCK);
        // A clock behind the recorded floor still gives one above it.
        let floor = second + 1_000_000;
        let behind = assign_at(now, floor);
        assert_eq!(behind, floor + 1);
        // Later assignments stay above it and its block, even with the floor
        // forgotten.
        assert!(assign_at(now, 0) >= behind + drasi_contracts::INCARNATION_BLOCK);
        // A clock ahead of everything is taken as it is.
        let ahead = behind + 5_000_000;
        assert_eq!(assign_at(ahead, 0), ahead);
    }
}
