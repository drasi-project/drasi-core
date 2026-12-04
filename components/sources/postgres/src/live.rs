// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! State a source shares with the paired providers its coordinator opens.
//!
//! - **The furthest emission.** A catch-up read stops where the running
//!   source has already emitted, and its last record carries the live
//!   source's own number for that position. Every change the source emits
//!   later is after that position and numbered above it, so a returning
//!   subscriber continues on the live stream without a gap or a repeat.
//! - **The main slot.** Every subscriber's positions name the one slot the
//!   source streams from. Only the first snapshot creates it; a later
//!   snapshot exports from a temporary slot and hands over the main one.

use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_postgres_common::capture::changes::{compare_change_positions, ChangePosition};
use std::sync::Mutex;

/// The furthest position the running source has emitted and the last
/// number it used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Emitted {
    /// The furthest change position (changes output only).
    pub change: Option<ChangePosition>,
    /// The furthest commit LSN covered (both outputs).
    pub lsn: u64,
    /// The last change number used. Every later emission is numbered above.
    pub sequence: u64,
}

/// Shared between a source and the providers its coordinator opens.
#[derive(Default)]
pub(crate) struct Shared {
    emitted: Mutex<Option<Emitted>>,
    /// The main slot, once a snapshot created it or a position named it.
    pub main: tokio::sync::Mutex<Option<String>>,
}

impl Shared {
    /// A started worker: it emits after `change` (or `lsn`) and numbers above
    /// `sequence`.
    pub(crate) fn start(&self, change: Option<ChangePosition>, lsn: u64, sequence: u64) {
        *self.lock() = Some(Emitted {
            change,
            lsn,
            sequence,
        });
    }

    /// The worker stopped; nothing is emitted until it starts again.
    pub(crate) fn stop(&self) {
        *self.lock() = None;
    }

    pub(crate) fn emitted(&self) -> Option<Emitted> {
        self.lock().clone()
    }

    /// A changes output emitted `position`.
    pub(crate) fn change(&self, position: &ChangePosition) {
        if let Some(emitted) = self.lock().as_mut() {
            emitted.sequence = emitted.sequence.max(position.sequence);
            let further = emitted.change.as_ref().is_none_or(|change| {
                compare_change_positions(position, change)
                    .map_or(true, |order| order == std::cmp::Ordering::Greater)
            });
            if further {
                emitted.lsn = emitted.lsn.max(position.commit_lsn);
                emitted.change = Some(position.clone());
            }
        }
    }

    /// A whole-transaction output emitted the commit at `lsn`, which is
    /// also its number.
    pub(crate) fn commit(&self, lsn: u64) {
        if let Some(emitted) = self.lock().as_mut() {
            emitted.lsn = emitted.lsn.max(lsn);
            emitted.sequence = emitted.sequence.max(lsn);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Emitted>> {
        self.emitted.lock_recover()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position(commit: u64, offset: Option<usize>, count: usize, sequence: u64) -> ChangePosition {
        ChangePosition {
            version: 1,
            binding: [3; 32],
            commit_lsn: commit,
            previous_lsn: commit - 1,
            offset,
            count,
            sequence,
            managed_slot: Some("main".into()),
        }
    }

    #[test]
    fn the_furthest_emission_survives_a_rewind_and_numbers_only_rise() {
        let shared = Shared::default();
        shared.change(&position(10, Some(0), 1, 5));
        assert_eq!(shared.emitted(), None, "a stopped source records nothing");
        shared.start(None, 0, 4);
        shared.change(&position(10, Some(0), 2, 5));
        shared.change(&position(10, Some(1), 2, 6));
        // A rewound stream sends an older position with a higher number.
        shared.change(&position(10, Some(0), 2, 7));
        let emitted = shared.emitted().expect("running");
        assert_eq!(emitted.change, Some(position(10, Some(1), 2, 6)));
        assert_eq!((emitted.lsn, emitted.sequence), (10, 7));
        shared.stop();
        assert_eq!(shared.emitted(), None);
        shared.start(None, 20, 20);
        shared.commit(30);
        shared.commit(25);
        assert_eq!(
            shared.emitted(),
            Some(Emitted {
                change: None,
                lsn: 30,
                sequence: 30
            })
        );
    }
}
