// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Changes outputs: one envelope per change, each carrying a [`ChangePosition`].
//!
//! A transaction is buffered until its commit while it fits within
//! `maxTransactionChanges` and `maxTransactionBytes`, so each change knows the
//! transaction's change count and the last change confirms the commit. A larger
//! transaction is streamed instead: its changes are emitted as they decode with
//! an unknown count, and the commit emits a progress record that completes
//! it. Changes outputs promise no transaction atomicity, so no size stops them.
//! Progress records (no row) also mark commits without selected rows and
//! quiet WAL ranges, so committed cursors follow the WAL.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use drasi_plugin_sdk::contracts::{
    graph::exchange::{SourceEvent, SourceEventWrapper},
    GraphChangeCodec, OutputEnvelope, PortId, SourceProgressSnapshot, SourceTransactionLimits,
    StreamId,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_postgres_common::{
    capture::{
        changes::{change_checkpoint, compare_change_positions, ChangePosition},
        Changes, Transactions,
    },
    types::TransactionInfo,
};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use tokio::time::Instant;

/// Orders row positions by the WAL coverage they validate, never by a
/// subscriber's logical counters. Positions from another source binding
/// cannot be ordered.
pub(crate) struct ChangePositionComparator;

impl drasi_plugin_sdk::contracts::InputPositionComparator for ChangePositionComparator {
    fn is_after(&self, event: &[u8], handled: &[u8]) -> Result<bool> {
        let event: ChangePosition = serde_json::from_slice(event)?;
        let handled: ChangePosition = serde_json::from_slice(handled)?;
        Ok(compare_change_positions(&event, &handled)? == std::cmp::Ordering::Greater)
    }
}

/// The changes source's ordering rule, which every subscriber receives when its
/// edge is installed.
pub(crate) fn position_policy(
    source: &drasi_plugin_sdk::contracts::ComponentId,
) -> Result<Arc<drasi_plugin_sdk::contracts::InputPositionPolicy>> {
    Ok(Arc::new(
        drasi_plugin_sdk::contracts::InputPositionPolicy::new(
            drasi_plugin_sdk::contracts::SourceProgressKey::Source(source.clone()),
            Arc::new(ChangePositionComparator),
        ),
    ))
}

/// The transaction being decoded.
struct Open {
    commit_lsn: u64,
    timestamp: DateTime<Utc>,
    /// Changes decoded so far, which is the next row's offset.
    decoded: usize,
    /// Buffered changes and their estimated size while not streaming.
    buffer: Vec<SourceChange>,
    bytes: usize,
    /// The transaction outgrew the limits; its rows stream.
    streaming: bool,
    /// Rows at or below this offset are already handled (a partial cursor
    /// replays its commit), with the cursor's known count, if any.
    handled: Option<(usize, usize)>,
    /// A handled or emitted row of this transaction did not know the count,
    /// so the commit must be completed by a progress record.
    open_rows: bool,
    deadline: Instant,
}

/// Where a catch-up read stops: the live source's furthest emission and
/// the number it carries.
pub(crate) struct Bound {
    position: ChangePosition,
    sequence: u64,
    reached: bool,
}

impl Bound {
    pub(crate) fn new(position: ChangePosition, sequence: u64) -> Self {
        Self {
            position,
            sequence,
            reached: false,
        }
    }
}

/// Where a catch-up read places a position against its bound.
enum Place {
    /// Before the bound: numbered by the catch-up.
    Below,
    /// At the bound: numbered as the live source numbered it.
    At(u64),
    /// After the bound: left to the live stream.
    Beyond,
}

const NUMBERING: &str =
    "PostgreSQL catch-up needs more change numbers than the live source left below its position";

pub(crate) struct ChangeEmission {
    stream: StreamId,
    resume: Option<ChangePosition>,
    sequence: u64,
    previous_lsn: u64,
    transport: Arc<AtomicU64>,
    limits: SourceTransactionLimits,
    open: Option<Open>,
    /// The live source's record of what it emitted, which catch-up reads
    /// stop at.
    live: Option<Arc<crate::live::Shared>>,
    /// A catch-up read's bound; `None` for the live stream.
    bound: Option<Bound>,
    /// A catch-up read's last emitted position.
    last: Option<ChangePosition>,
}

impl ChangeEmission {
    /// `reserved` is the floor of the source's logical numbering: rows are
    /// numbered above every number it sent before, also after a crash.
    pub(crate) fn new(
        stream: StreamId,
        resume: Option<ChangePosition>,
        reserved: u64,
        previous_lsn: u64,
        transport: Arc<AtomicU64>,
        limits: SourceTransactionLimits,
    ) -> Self {
        Self {
            stream,
            sequence: resume
                .as_ref()
                .map_or(0, |position| position.sequence)
                .max(reserved),
            resume,
            previous_lsn,
            transport,
            limits,
            open: None,
            live: None,
            bound: None,
            last: None,
        }
    }

    /// Records every emission in the live source's shared state.
    pub(crate) fn with_live(mut self, live: Arc<crate::live::Shared>) -> Self {
        self.live = Some(live);
        self
    }

    /// Makes this a catch-up read that stops at `bound`.
    pub(crate) fn catching_up(mut self, bound: Bound) -> Self {
        self.bound = Some(bound);
        self
    }

    /// Returns the last number used: every later row is numbered above it.
    pub(crate) fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Returns whether a catch-up read reached its bound: everything after it is the live
    /// stream's.
    pub(crate) fn reached(&self) -> bool {
        self.bound.as_ref().is_some_and(|bound| bound.reached)
    }

    /// Returns the last position a catch-up read emitted.
    pub(crate) fn last(&self) -> Option<&ChangePosition> {
        self.last.as_ref()
    }

    /// Returns the port view's confirmed position, as standby feedback.
    ///
    /// The view confirms the oldest position its active subscribers saved,
    /// which can be beyond what this run has emitted: after a restart that
    /// resumed from an older subscriber, a sibling's position saved before
    /// the restart becomes the oldest once that subscriber leaves. Every
    /// active subscriber has handled that position, so it is valid feedback.
    /// Its binding is still checked, and its number cannot be above every
    /// number the source sent: the view reserves numbers above all of them.
    pub(crate) fn confirmed(
        &self,
        progress: &SourceProgressSnapshot,
        transaction: &Transactions,
    ) -> Result<Option<u64>> {
        change_checkpoint(progress, &transaction.source, transaction.binding)?
            .map(|position| {
                anyhow::ensure!(
                    position.sequence <= self.sequence,
                    "PostgreSQL row cursor is numbered above every change the source sent"
                );
                Ok(position.feedback_lsn())
            })
            .transpose()
    }

    /// Returns whether a pause may take effect now: between transactions, or while
    /// a transaction streams (its rows carry partial cursors). A buffered
    /// transaction is finished first.
    pub(crate) fn at_boundary(&self) -> bool {
        self.open.as_ref().is_none_or(|open| open.streaming)
    }

    /// Returns the deadline of a buffered transaction. A streaming transaction has
    /// none: its rows are already flowing.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.open
            .as_ref()
            .filter(|open| !open.streaming)
            .map(|open| open.deadline)
    }

    pub(crate) fn begin(&mut self, info: &TransactionInfo) -> Result<()> {
        anyhow::ensure!(self.open.is_none(), "PostgreSQL row transaction overlaps");
        let handled = match &self.resume {
            Some(position) if !position.complete() => {
                anyhow::ensure!(
                    position.commit_lsn == info.commit_lsn,
                    "retained PostgreSQL partial transaction changed or is missing"
                );
                Some((
                    position.offset.context("missing PostgreSQL row offset")?,
                    position.count,
                ))
            }
            _ => None,
        };
        self.open = Some(Open {
            commit_lsn: info.commit_lsn,
            timestamp: info.commit_timestamp,
            decoded: 0,
            buffer: Vec::new(),
            bytes: 0,
            streaming: false,
            open_rows: handled.is_some_and(|(_, count)| count == 0),
            handled,
            deadline: Instant::now()
                .checked_add(self.limits.duration())
                .context("PostgreSQL transaction deadline overflow")?,
        });
        Ok(())
    }

    /// Takes one message's changes. Buffered changes wait for the commit; a
    /// transaction that outgrows the limits starts streaming here.
    pub(crate) fn push(
        &mut self,
        changes: Changes,
        transaction: &Transactions,
        output: &mut VecDeque<OutputEnvelope>,
    ) -> Result<()> {
        let open = self
            .open
            .as_mut()
            .context("PostgreSQL row outside transaction")?;
        if !open.streaming {
            open.bytes = open.bytes.saturating_add(changes.bytes);
            open.buffer.extend(changes);
            if open.buffer.len() <= self.limits.max_changes.get()
                && open.bytes <= self.limits.max_bytes.get()
            {
                return Ok(());
            }
            log::info!(
                "PostgreSQL transaction {:X} exceeds the buffering limits; streaming its rows",
                open.commit_lsn
            );
            open.streaming = true;
            let buffered = std::mem::take(&mut open.buffer);
            for change in buffered {
                self.emit_row(change, None, transaction, output)?;
            }
            return Ok(());
        }
        for change in changes {
            self.emit_row(change, None, transaction, output)?;
        }
        Ok(())
    }

    /// Completes the open transaction. A commit without selected rows emits
    /// a progress record only when `idle` asks for one.
    pub(crate) fn commit(
        &mut self,
        info: &TransactionInfo,
        idle: bool,
        transaction: &Transactions,
        output: &mut VecDeque<OutputEnvelope>,
    ) -> Result<()> {
        let open = self
            .open
            .as_mut()
            .context("PostgreSQL commit without rows")?;
        anyhow::ensure!(
            open.commit_lsn == info.commit_lsn,
            "PostgreSQL commit does not match its rows"
        );
        let count = open.decoded + open.buffer.len();
        if let Some((offset, known)) = open.handled {
            anyhow::ensure!(
                offset < count && (known == 0 || known == count),
                "retained PostgreSQL partial transaction changed or is missing"
            );
        }
        let buffered = std::mem::take(&mut open.buffer);
        let streamed = open.streaming || open.open_rows;
        for change in buffered {
            self.emit_row(change, Some(count), transaction, output)?;
        }
        if streamed || (count == 0 && idle) {
            if let Some(record) =
                self.progress_record(info.commit_lsn, info.commit_timestamp, transaction)?
            {
                output.push_back(record);
            }
        }
        self.open = None;
        self.admit(info.commit_lsn);
        Ok(())
    }

    /// Emits a progress record at `lsn`, a boundary holding no unhandled change.
    pub(crate) fn progress(
        &mut self,
        lsn: u64,
        timestamp: DateTime<Utc>,
        transaction: &Transactions,
    ) -> Result<OutputEnvelope> {
        anyhow::ensure!(
            self.open.is_none(),
            "PostgreSQL progress inside a transaction"
        );
        let record = self
            .progress_record(lsn, timestamp, transaction)?
            .context("PostgreSQL progress record beyond a catch-up bound")?;
        self.admit(lsn);
        Ok(record)
    }

    /// The WAL is proven to hold nothing more up to the bound: a later
    /// commit began, or a keepalive passed it. A catch-up read that has not
    /// reached its bound ends with a progress record at the bound, numbered
    /// as the live source numbered it, so the subscriber's position covers
    /// every change the live stream sent before it switched on.
    pub(crate) fn finish(
        &mut self,
        timestamp: DateTime<Utc>,
        transaction: &Transactions,
    ) -> Result<Option<OutputEnvelope>> {
        let Some(bound) = self.bound.as_mut().filter(|bound| !bound.reached) else {
            return Ok(None);
        };
        bound.reached = true;
        anyhow::ensure!(
            self.open.is_none(),
            "PostgreSQL catch-up ended inside a transaction"
        );
        anyhow::ensure!(
            bound.position.offset.is_none(),
            "PostgreSQL catch-up passed a row the live source emitted without reading it"
        );
        anyhow::ensure!(bound.sequence > self.sequence, NUMBERING);
        let (lsn, sequence) = (bound.position.commit_lsn, bound.sequence);
        self.sequence = sequence;
        let position = ChangePosition::progress(
            transaction.binding,
            lsn,
            sequence,
            transaction.managed_slot.clone(),
        );
        self.encode(position, None, timestamp, transaction)
            .map(Some)
    }

    /// Places `position` (numbered provisionally) against a catch-up bound.
    fn place(&mut self, position: &ChangePosition) -> Result<Place> {
        let Some(bound) = self.bound.as_mut() else {
            return Ok(Place::Below);
        };
        if bound.reached {
            return Ok(Place::Beyond);
        }
        Ok(match compare_change_positions(position, &bound.position)? {
            std::cmp::Ordering::Less => Place::Below,
            std::cmp::Ordering::Equal => {
                bound.reached = true;
                Place::At(bound.sequence)
            }
            std::cmp::Ordering::Greater => {
                bound.reached = true;
                Place::Beyond
            }
        })
    }

    /// The number of a position placed against a catch-up bound: the
    /// catch-up's own below it, the live source's at it. `None` after it.
    fn number(
        &mut self,
        place: Place,
        own: impl FnOnce(&mut Self) -> Result<u64>,
    ) -> Result<Option<u64>> {
        let sequence = match place {
            Place::Beyond => return Ok(None),
            Place::At(sequence) => {
                anyhow::ensure!(sequence > self.sequence, NUMBERING);
                self.sequence = sequence;
                sequence
            }
            Place::Below => {
                let sequence = own(self)?;
                if let Some(bound) = &self.bound {
                    anyhow::ensure!(sequence < bound.sequence, NUMBERING);
                }
                sequence
            }
        };
        Ok(Some(sequence))
    }

    /// One sequence for a progress record, which has no separate transport
    /// sequence: the next logical sequence, raised to the next transport
    /// sequence so both stay increasing.
    fn record_sequence(&mut self) -> Result<u64> {
        let logical = self.next_sequence()?;
        let previous = self
            .transport
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1).map(|next| next.max(logical))
            })
            .map_err(|_| anyhow::anyhow!("PostgreSQL row transport sequence exhausted"))?;
        let sequence = previous
            .checked_add(1)
            .context("PostgreSQL row transport sequence exhausted")?
            .max(logical);
        self.sequence = sequence;
        Ok(sequence)
    }

    fn admit(&mut self, lsn: u64) {
        self.previous_lsn = self.previous_lsn.max(lsn);
        self.resume = None;
    }

    fn progress_record(
        &mut self,
        lsn: u64,
        timestamp: DateTime<Utc>,
        transaction: &Transactions,
    ) -> Result<Option<OutputEnvelope>> {
        let mut position = ChangePosition::progress(
            transaction.binding,
            lsn,
            self.provisional()?,
            transaction.managed_slot.clone(),
        );
        let place = self.place(&position)?;
        let Some(sequence) = self.number(place, Self::record_sequence)? else {
            return Ok(None);
        };
        position.sequence = sequence;
        self.encode(position, None, timestamp, transaction)
            .map(Some)
    }

    /// A number for comparing a position before it is numbered.
    fn provisional(&self) -> Result<u64> {
        self.sequence
            .checked_add(1)
            .context("PostgreSQL row sequence exhausted")
    }

    /// Emits the next row of the open transaction, unless a partial cursor
    /// already handled it. `count` is `None` while streaming.
    fn emit_row(
        &mut self,
        change: SourceChange,
        count: Option<usize>,
        transaction: &Transactions,
        output: &mut VecDeque<OutputEnvelope>,
    ) -> Result<()> {
        let open = self
            .open
            .as_mut()
            .context("PostgreSQL row outside transaction")?;
        let offset = open.decoded;
        open.decoded += 1;
        if open.handled.is_some_and(|(handled, _)| offset <= handled) {
            return Ok(());
        }
        open.open_rows |= count.is_none();
        let (commit_lsn, timestamp) = (open.commit_lsn, open.timestamp);
        let mut position = ChangePosition {
            version: 1,
            binding: transaction.binding,
            commit_lsn,
            previous_lsn: self.previous_lsn,
            offset: Some(offset),
            count: count.unwrap_or(0),
            sequence: self.provisional()?,
            managed_slot: transaction.managed_slot.clone(),
        };
        let place = self.place(&position)?;
        let Some(sequence) = self.number(place, Self::next_sequence)? else {
            return Ok(());
        };
        position.sequence = sequence;
        output.push_back(self.encode(position, Some(change), timestamp, transaction)?);
        Ok(())
    }

    fn next_sequence(&mut self) -> Result<u64> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("PostgreSQL row sequence exhausted")?;
        Ok(self.sequence)
    }

    fn encode(
        &mut self,
        position: ChangePosition,
        change: Option<SourceChange>,
        timestamp: DateTime<Utc>,
        transaction: &Transactions,
    ) -> Result<OutputEnvelope> {
        position.validate()?;
        if let Some(live) = &self.live {
            live.change(&position);
        }
        if self.bound.is_some() {
            self.last = Some(position.clone());
        }
        let stream = self.stream.clone();
        let bytes = serde_json::to_vec(&position)?;
        let envelope = match change {
            Some(change) => GraphChangeCodec::encode_source_event(
                Arc::new(
                    SourceEventWrapper::new(
                        transaction.source.clone(),
                        SourceEvent::Change(change),
                        timestamp,
                        position.sequence,
                    )
                    .with_source_position(bytes.into()),
                ),
                &transaction.source,
                stream,
                self.next_transport()?,
                None,
            )?,
            // A record's sequence is both its logical and transport sequence.
            None => GraphChangeCodec::encode_source_progress(
                &transaction.source,
                stream,
                position.sequence,
                bytes.into(),
                timestamp,
            )?,
        };
        Ok(OutputEnvelope {
            execution_context: drasi_plugin_sdk::contracts::telemetry::ExecutionContext::current(),
            port: PortId::try_new("out")?,
            envelope,
        })
    }

    fn next_transport(&self) -> Result<u64> {
        Ok(self
            .transport
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| anyhow::anyhow!("PostgreSQL row transport sequence exhausted"))?
            + 1)
    }

    /// Replays from `position`, keeping the logical numbering: a row sent
    /// again is numbered above everything sent before, so a subscriber that
    /// already handled it drops it by position and a faster one never sees a
    /// number go backward.
    pub(crate) fn rewind(&mut self, position: Option<ChangePosition>, previous_lsn: u64) {
        self.sequence = self
            .sequence
            .max(position.as_ref().map_or(0, |position| position.sequence));
        self.resume = position;
        self.previous_lsn = previous_lsn;
        self.open = None;
    }
}
