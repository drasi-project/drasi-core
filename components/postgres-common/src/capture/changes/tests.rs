// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_core_types::interface::SourceCheckpoint;
use std::sync::Arc;

const BINDING: [u8; 32] = [9; 32];
const COMPONENT_NAMESPACE: &str = "d02c756d-aa75-5d47-811f-edc9b57a01c7";

fn id(value: &str) -> ComponentId {
    ComponentId::derive_owned(&ComponentId::try_new(COMPONENT_NAMESPACE).unwrap(), value).unwrap()
}

fn row(commit: u64, previous: u64, offset: usize, count: usize, sequence: u64) -> ChangePosition {
    ChangePosition {
        version: 1,
        binding: BINDING,
        commit_lsn: commit,
        previous_lsn: previous,
        offset: Some(offset),
        count,
        sequence,
        managed_slot: None,
    }
}

fn boundary(commit: u64) -> ChangePosition {
    ChangePosition::snapshot(BINDING, format!("owned_{}", "a".repeat(32)), commit)
}

fn state(position: &ChangePosition) -> Arc<SourceProgressSnapshot> {
    Arc::new(SourceProgressSnapshot {
        ready: true,
        admitting: true,
        recovered: true,
        persistent: false,
        checkpoints: BTreeMap::from([(
            SourceProgressKey::Source(id("source").clone()),
            SourceCheckpoint::new(
                position.sequence,
                Some(serde_json::to_vec(position).unwrap().into()),
            ),
        )]),
        ..Default::default()
    })
}

#[test]
fn configured_snapshot_has_an_explicit_format_without_managed_slot_ownership() -> Result<()> {
    let configured = ChangePosition::configured_snapshot(BINDING, 100);
    configured.validate()?;
    assert!(configured.is_configured_snapshot());
    assert_eq!(configured.feedback_lsn(), 100);
    assert_eq!(
        compare_change_positions(&configured, &row(100, 80, 2, 3, 9))?,
        Ordering::Equal
    );
    assert_eq!(
        compare_change_positions(&configured, &row(100, 80, 1, 3, 10))?,
        Ordering::Greater
    );
    let mut invalid = configured.clone();
    invalid.version = 1;
    assert!(
        invalid.validate().is_err(),
        "old snapshots must retain actual managed ownership"
    );
    invalid = configured.clone();
    invalid.managed_slot = Some("must-not-own".into());
    assert!(invalid.validate().is_err());
    invalid = row(100, 80, 0, 3, 1);
    invalid.version = 2;
    assert!(
        invalid.validate().is_err(),
        "version two is not a new plain row format"
    );
    invalid = configured;
    invalid.sequence = 1;
    assert!(invalid.validate().is_err());
    Ok(())
}

#[test]
fn wal_order_does_not_compare_independent_logical_or_transport_sequences() -> Result<()> {
    let earlier = row(100, 50, 0, 3, 9000);
    let later = row(101, 80, 0, 2, 1);
    assert_eq!(compare_change_positions(&earlier, &later)?, Ordering::Less);
    assert_eq!(
        compare_change_positions(&later, &earlier)?,
        Ordering::Greater
    );
    assert_eq!(
        compare_change_positions(&earlier, &row(100, 50, 1, 3, 4))?,
        Ordering::Less
    );
    assert_eq!(
        compare_change_positions(&earlier, &row(100, 70, 0, 3, 1))?,
        Ordering::Equal,
        "different initial feedback floors do not change the WAL row position"
    );
    assert_eq!(
        compare_change_positions(&later, &boundary(200))?,
        Ordering::Less
    );
    Ok(())
}

#[test]
fn bootstrap_boundaries_are_after_commit_not_row_zero() -> Result<()> {
    let snapshot = boundary(100);
    let partial = row(100, 80, 1, 3, 42);
    let completed = row(100, 80, 2, 3, 43);
    assert_eq!(
        compare_change_positions(&partial, &snapshot)?,
        Ordering::Less
    );
    assert_eq!(
        compare_change_positions(&snapshot, &partial)?,
        Ordering::Greater
    );
    assert_eq!(
        compare_change_positions(&completed, &snapshot)?,
        Ordering::Equal
    );
    assert_eq!(
        compare_change_positions(&snapshot, &completed)?,
        Ordering::Equal
    );
    assert_eq!(
        compare_change_positions(&row(99, 80, 0, 1, 9000), &snapshot)?,
        Ordering::Less
    );
    assert_eq!(
        compare_change_positions(&snapshot, &row(101, 100, 0, 2, 1))?,
        Ordering::Less
    );
    Ok(())
}

#[test]
fn comparisons_reject_different_bindings_invalid_positions_and_inconsistent_counts() {
    let valid = row(100, 80, 2, 3, 43);
    let mut other_binding = boundary(200);
    other_binding.binding = [8; 32];
    assert!(compare_change_positions(&valid, &other_binding).is_err());
    assert!(compare_change_positions(&valid, &row(100, 80, 3, 4, 44)).is_err());
    assert!(compare_change_positions(&valid, &row(100, 80, 3, 3, 44)).is_err());
    assert!(compare_change_positions(&valid, &row(100, 100, 0, 1, 1)).is_err());
    let mut invalid_snapshot = boundary(100);
    invalid_snapshot.count = 3;
    assert!(compare_change_positions(&valid, &invalid_snapshot).is_err());
}

#[test]
fn full_width_positions_order_without_incrementing_the_lsn_or_overflowing_offsets() -> Result<()> {
    let partial = row(u64::MAX, u64::MAX - 1, usize::MAX - 2, usize::MAX, u64::MAX);
    let complete = row(u64::MAX, u64::MAX - 1, usize::MAX - 1, usize::MAX, 1);
    let snapshot = boundary(u64::MAX);
    assert_eq!(
        compare_change_positions(&partial, &complete)?,
        Ordering::Less
    );
    assert_eq!(
        compare_change_positions(&complete, &snapshot)?,
        Ordering::Equal
    );
    assert_eq!(partial.feedback_lsn(), u64::MAX - 1);
    assert_eq!(snapshot.feedback_lsn(), u64::MAX);
    assert!(
        compare_change_positions(&row(u64::MAX, 0, usize::MAX, usize::MAX, 1), &snapshot).is_err()
    );
    Ok(())
}

#[test]
fn progress_records_and_streamed_rows_order_with_commits_and_rows() -> Result<()> {
    let progress = ChangePosition::progress(BINDING, 100, 7, None);
    progress.validate()?;
    assert!(progress.complete() && !progress.is_open());
    assert_eq!(progress.feedback_lsn(), 100);
    let open = ChangePosition {
        count: 0,
        ..row(100, 80, 5, 3, 6)
    };
    open.validate()?;
    assert!(open.is_open() && !open.complete());
    assert_eq!(
        open.feedback_lsn(),
        80,
        "a streamed row never confirms its commit"
    );
    // A streamed row orders by offset against a known-count row of the same
    // commit and before the commit's completion record.
    assert_eq!(
        compare_change_positions(&open, &row(100, 80, 6, 9, 8))?,
        Ordering::Less
    );
    assert_eq!(compare_change_positions(&open, &progress)?, Ordering::Less);
    assert_eq!(
        compare_change_positions(&progress, &boundary(100))?,
        Ordering::Equal,
        "a progress record covers its LSN like a snapshot boundary"
    );
    let mut invalid = progress.clone();
    invalid.previous_lsn = 90;
    assert!(invalid.validate().is_err());
    invalid = progress;
    invalid.version = 2;
    assert!(invalid.validate().is_err());
    Ok(())
}

#[test]
fn rebound_and_corrupt_row_checkpoints_are_errors() -> Result<()> {
    let valid = row(100, 80, 0, 1, 1);
    assert!(change_checkpoint(&state(&valid), &id("source"), BINDING)?.is_some());
    for condition in ["binding", "sequence", "position"] {
        let mut snapshot = state(&valid);
        let checkpoint = Arc::make_mut(&mut snapshot)
            .checkpoints
            .get_mut(&SourceProgressKey::Source(id("source").clone()))
            .unwrap();
        match condition {
            "binding" => {
                let mut position = valid.clone();
                position.binding = [4; 32];
                checkpoint.source_position = Some(serde_json::to_vec(&position)?.into());
            }
            "sequence" => checkpoint.sequence = 2,
            "position" => checkpoint.source_position = None,
            _ => unreachable!(),
        }
        assert!(
            change_checkpoint(&snapshot, &id("source"), BINDING).is_err(),
            "{condition}"
        );
    }
    Ok(())
}
