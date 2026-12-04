// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Whole-transaction outputs: each commit is assembled within
//! `maxTransactionChanges`, `maxTransactionBytes` and
//! `maxTransactionDurationMs` and emitted as one source transaction, never a
//! prefix. A commit beyond a limit fails the source with a typed
//! `SourceTransactionError::Limit` before anything of it is published or
//! acknowledged; raising the limit replays it whole. Empty committed
//! transactions are the progress records of these outputs.

use anyhow::{Context, Result};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use drasi_plugin_sdk::contracts::{
    ComponentId, OutputEnvelope, PortId, SourceTransactionBuilder, SourceTransactionLimits,
    StreamId,
};
use drasi_postgres_common::capture::{Changes, Position};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tokio::time::Instant;

pub(crate) struct TransactionEmission {
    source: ComponentId,
    stream: StreamId,
    limits: SourceTransactionLimits,
    transport: Arc<AtomicU64>,
    /// The open transaction's assembly and its change count.
    open: Option<(SourceTransactionBuilder, usize)>,
    /// The live source's record of what it emitted, which catch-up reads
    /// stop at.
    live: Option<Arc<crate::live::Shared>>,
}

impl TransactionEmission {
    pub(crate) fn new(
        source: ComponentId,
        stream: StreamId,
        limits: SourceTransactionLimits,
        transport: Arc<AtomicU64>,
    ) -> Self {
        Self {
            source,
            stream,
            limits,
            transport,
            open: None,
            live: None,
        }
    }

    /// Records every emission in the live source's shared state.
    pub(crate) fn with_live(mut self, live: Arc<crate::live::Shared>) -> Self {
        self.live = Some(live);
        self
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.open.as_ref().map(|(builder, _)| builder.deadline())
    }

    pub(crate) fn check_deadline(&mut self) -> Result<()> {
        if let Some((builder, _)) = &mut self.open {
            builder.check_deadline()?;
        }
        Ok(())
    }

    pub(crate) fn begin(&mut self) -> Result<()> {
        anyhow::ensure!(self.open.is_none(), "incomplete PostgreSQL transaction");
        self.open = Some((SourceTransactionBuilder::new(&self.source, self.limits)?, 0));
        Ok(())
    }

    pub(crate) fn push(&mut self, changes: Changes) -> Result<()> {
        let (builder, count) = self
            .open
            .as_mut()
            .context("PostgreSQL change outside transaction")?;
        for change in changes {
            builder.push(change)?;
            *count += 1;
        }
        Ok(())
    }

    /// Completes the open transaction. A transaction without selected
    /// changes is emitted only when `idle` asks for a progress record.
    pub(crate) fn commit(
        &mut self,
        commit_lsn: u64,
        timestamp: DateTime<Utc>,
        idle: bool,
        binding: [u8; 32],
        managed_slot: Option<&str>,
    ) -> Result<Option<OutputEnvelope>> {
        let (builder, count) = self.open.take().context("Commit without assembly")?;
        if count == 0 && !idle {
            return Ok(None);
        }
        self.emit(builder, commit_lsn, timestamp, binding, managed_slot)
            .map(Some)
    }

    /// Emits an empty committed transaction at `lsn`, a boundary holding no
    /// unhandled change: the progress record of a whole-transaction output.
    pub(crate) fn progress(
        &mut self,
        lsn: u64,
        timestamp: DateTime<Utc>,
        binding: [u8; 32],
        managed_slot: Option<&str>,
    ) -> Result<OutputEnvelope> {
        anyhow::ensure!(
            self.open.is_none(),
            "PostgreSQL progress inside a transaction"
        );
        let builder = SourceTransactionBuilder::new(&self.source, self.limits)?;
        self.emit(builder, lsn, timestamp, binding, managed_slot)
    }

    fn emit(
        &mut self,
        builder: SourceTransactionBuilder,
        lsn: u64,
        timestamp: DateTime<Utc>,
        binding: [u8; 32],
        managed_slot: Option<&str>,
    ) -> Result<OutputEnvelope> {
        // The commit LSN is the logical sequence.
        let position = serde_json::to_vec(&Position {
            version: 1,
            binding,
            commit_lsn: lsn,
            managed_slot: managed_slot.map(str::to_owned),
        })?;
        let transaction = builder.commit(
            Bytes::copy_from_slice(&lsn.to_be_bytes()),
            Bytes::from(position),
        )?;
        let transport = self
            .transport
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| anyhow::anyhow!("PostgreSQL transport sequence exhausted"))?
            + 1;
        let envelope =
            transaction.into_replay_envelope(self.stream.clone(), lsn, transport, timestamp)?;
        if let Some(live) = &self.live {
            live.commit(lsn);
        }
        Ok(OutputEnvelope {
            execution_context: drasi_plugin_sdk::contracts::telemetry::ExecutionContext::current(),
            port: PortId::try_new("out")?,
            envelope,
        })
    }

    pub(crate) fn rewind(&mut self) {
        self.open = None;
    }
}
