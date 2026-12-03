// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source's committed progress, read from its port view: the committed
//! cursor, the sequence floor, and the checks that fence a failed, reset or
//! rebound view.
//!
//! A momentarily not-ready view (a subscriber restarting) neither fails nor
//! holds the source. Failure, reset, a lost or regressed cursor and a cursor
//! under another binding are fatal.

use anyhow::{ensure, Context, Result};
use drasi_mssql_common::capture::Cursor;
use drasi_plugin_sdk::contracts::{
    ComponentId, SourceProgressKey, SourceProgressSnapshot, StreamId,
};
use std::cmp::Ordering;

/// What one reading of the committed progress found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProgressReading {
    /// The owner's committed cursor, if it has one.
    pub committed: Option<Cursor>,
    /// The largest logical or transport sequence the owner has seen.
    pub sequence: u64,
}

/// Follows the committed progress in the port view across one activation.
pub(crate) struct CommittedProgress {
    source: ComponentId,
    stream: StreamId,
    /// The reset generation and cursor of the previous reading.
    observed: Option<(u64, Option<Cursor>)>,
}

impl CommittedProgress {
    pub(crate) fn new(source: ComponentId, stream: StreamId) -> Self {
        Self {
            source,
            stream,
            observed: None,
        }
    }

    pub(crate) fn observe(&mut self, snapshot: &SourceProgressSnapshot) -> Result<ProgressReading> {
        if let Some(failure) = &snapshot.failure {
            anyhow::bail!("SQL Server progress owner failed: {failure}");
        }
        let checkpoint = snapshot
            .checkpoints
            .get(&SourceProgressKey::Source(self.source.clone()));
        let committed = checkpoint
            .map(|checkpoint| {
                Cursor::decode(
                    checkpoint
                        .source_position
                        .as_deref()
                        .context("SQL Server checkpoint has no CDC position")?,
                )
            })
            .transpose()?;
        if let Some((generation, previous)) = &self.observed {
            ensure!(
                *generation == snapshot.reset_generation,
                "SQL Server progress owner was reset during the activation; the source must be \
                 rebuilt"
            );
            if let Some(previous) = previous {
                let current = committed
                    .as_ref()
                    .context("SQL Server progress owner lost its cursor")?;
                ensure!(
                    current.compare(previous)? != Ordering::Less,
                    "SQL Server progress owner cursor regressed"
                );
            }
        }
        self.observed = Some((snapshot.reset_generation, committed.clone()));
        let sequence = checkpoint.map_or(0, |checkpoint| checkpoint.sequence).max(
            snapshot
                .transport_sequences
                .get(&self.stream)
                .copied()
                .unwrap_or(0),
        );
        Ok(ProgressReading {
            committed,
            sequence,
        })
    }
}
