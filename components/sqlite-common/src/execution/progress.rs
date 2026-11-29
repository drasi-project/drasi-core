// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Result;
use drasi_contracts::{SourceProgressSnapshot, SourceProgressView};
use std::sync::Arc;

/// Waits for the single owner and returns its first snapshot, advancing
/// `sequence` past the owner's last transport sequence.
pub async fn prepare(
    reader: &SourceProgressView,
    stream: &drasi_contracts::StreamId,
    sequence: &std::sync::atomic::AtomicU64,
) -> Result<Arc<SourceProgressSnapshot>> {
    // The factory declares that this progress must be durable; the graph
    // refuses a volatile binding before the source is constructed.
    let snapshot = reader.wait_ready().await?;
    sequence.fetch_max(
        snapshot
            .transport_sequences
            .get(stream)
            .copied()
            .unwrap_or(0),
        std::sync::atomic::Ordering::Relaxed,
    );
    Ok(snapshot)
}
