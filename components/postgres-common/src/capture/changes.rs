// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangePosition {
    pub version: u32,
    pub binding: [u8; 32],
    pub commit_lsn: u64,
    pub previous_lsn: u64,
    pub offset: Option<usize>,
    pub count: usize,
    pub sequence: u64,
    pub managed_slot: Option<String>,
}

/// Compares the coverage of two positions of the same PostgreSQL stream, not
/// subscriber-local logical counters. A snapshot boundary is after its
/// commit; the last row of that
/// commit has equal coverage. A snapshot's zero count does not describe the
/// transaction's row count.
pub fn compare_change_positions(left: &ChangePosition, right: &ChangePosition) -> Result<Ordering> {
    left.validate()?;
    right.validate()?;
    anyhow::ensure!(
        left.binding == right.binding,
        "cannot compare PostgreSQL row positions from different source bindings"
    );
    let commit = left.commit_lsn.cmp(&right.commit_lsn);
    if commit != Ordering::Equal {
        return Ok(commit);
    }
    if left.count > 0 && right.count > 0 && left.offset.is_some() && right.offset.is_some() {
        anyhow::ensure!(
            left.count == right.count,
            "PostgreSQL row positions disagree about the same transaction's change count"
        );
    }
    match (left.complete(), right.complete()) {
        (true, true) => Ok(Ordering::Equal),
        (true, false) => Ok(Ordering::Greater),
        (false, true) => Ok(Ordering::Less),
        (false, false) => Ok(left.offset.cmp(&right.offset)),
    }
}

impl ChangePosition {
    pub fn snapshot(binding: [u8; 32], slot: String, boundary: u64) -> Self {
        Self {
            version: 1,
            binding,
            commit_lsn: boundary,
            previous_lsn: boundary,
            offset: None,
            count: 0,
            sequence: 0,
            managed_slot: Some(slot),
        }
    }

    /// An after-commit snapshot of an externally configured live slot. Version
    /// two grants no managed-slot ownership and is only valid for this boundary.
    #[cfg(test)]
    pub(crate) fn configured_snapshot(binding: [u8; 32], boundary: u64) -> Self {
        Self {
            version: 2,
            binding,
            commit_lsn: boundary,
            previous_lsn: boundary,
            offset: None,
            count: 0,
            sequence: 0,
            managed_slot: None,
        }
    }

    /// A progress-only record: the source proved that nothing selected
    /// changed up to and including `lsn` (a commit without selected rows, a
    /// keepalive's WAL end or the end of a streamed transaction). It carries
    /// a logical sequence but no row.
    pub fn progress(
        binding: [u8; 32],
        lsn: u64,
        sequence: u64,
        managed_slot: Option<String>,
    ) -> Self {
        Self {
            version: 1,
            binding,
            commit_lsn: lsn,
            previous_lsn: lsn,
            offset: None,
            count: 0,
            sequence,
            managed_slot,
        }
    }

    pub fn is_configured_snapshot(&self) -> bool {
        self.version == 2 && self.offset.is_none() && self.managed_slot.is_none()
    }

    /// A row of a transaction streamed before its commit, so its change
    /// count is not known (`count` is zero). The commit's progress record
    /// completes the transaction.
    pub fn is_open(&self) -> bool {
        self.offset.is_some() && self.count == 0
    }

    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            self.commit_lsn > 0
                && match self.offset {
                    // A snapshot boundary has no sequence; a progress record
                    // has one.
                    None =>
                        self.count == 0
                            && self.previous_lsn == self.commit_lsn
                            && if self.sequence == 0 {
                                (self.version == 1 && self.managed_slot.is_some())
                                    || self.is_configured_snapshot()
                            } else {
                                self.version == 1
                            },
                    // A row of a known (count > 0) or streamed (count 0)
                    // transaction.
                    Some(offset) =>
                        self.version == 1
                            && (self.count == 0 || offset < self.count)
                            && self.sequence > 0
                            && self.previous_lsn < self.commit_lsn,
                },
            "invalid PostgreSQL row position"
        );
        Ok(())
    }

    pub fn complete(&self) -> bool {
        self.offset
            .is_none_or(|offset| self.count > 0 && offset + 1 == self.count)
    }

    pub fn feedback_lsn(&self) -> u64 {
        if self.complete() {
            self.commit_lsn
        } else {
            self.previous_lsn
        }
    }

    /// The furthest slot confirmation from which decoding still delivers
    /// what this position has not handled: its commit when complete, just
    /// below it while that commit is partial. Several subscribers confirm
    /// the slot in turn, so it may have confirmed beyond this position's own
    /// [`Self::feedback_lsn`] and still resume it.
    pub fn resume_floor(&self) -> u64 {
        if self.complete() {
            self.commit_lsn
        } else {
            self.commit_lsn.saturating_sub(1)
        }
    }
}

pub fn change_position(
    snapshot: &SourceProgressSnapshot,
    source: &ComponentId,
) -> Result<Option<ChangePosition>> {
    let Some(checkpoint) = snapshot
        .checkpoints
        .get(&SourceProgressKey::Source(source.clone()))
    else {
        return Ok(None);
    };
    let position: ChangePosition = serde_json::from_slice(
        checkpoint
            .source_position
            .as_deref()
            .context("PostgreSQL row checkpoint has no position")?,
    )?;
    position.validate()?;
    anyhow::ensure!(
        position.sequence == checkpoint.sequence,
        "PostgreSQL row checkpoint sequence mismatch"
    );
    Ok(Some(position))
}

pub fn change_checkpoint(
    snapshot: &SourceProgressSnapshot,
    source: &ComponentId,
    binding: [u8; 32],
) -> Result<Option<ChangePosition>> {
    let position = change_position(snapshot, source)?;
    if let Some(position) = &position {
        super::ensure_binding(position.binding, binding)?;
    }
    Ok(position)
}

pub fn change_live_config(
    config: &PostgresTransactionConfig,
    progress: &SourceProgressSnapshot,
    source: &ComponentId,
) -> Result<PostgresTransactionConfig> {
    config.validate_coordinated()?;
    anyhow::ensure!(
        progress.bootstrap_complete,
        "PostgreSQL row snapshot is incomplete"
    );
    let position = change_position(progress, source)?
        .context("PostgreSQL row snapshot has no committed position")?;
    let slot = position
        .managed_slot
        .context("PostgreSQL row snapshot has no slot ownership")?;
    validate_managed_slot(config.managed_prefix()?, &slot)?;
    Ok(config.with_active_slot(slot, position.commit_lsn))
}

#[cfg(test)]
mod tests;
