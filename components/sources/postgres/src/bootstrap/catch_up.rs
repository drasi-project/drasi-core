// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Catch-up for a returning subscriber from a temporary copy of the main
//! slot.
//!
//! The source streams one slot for every subscriber. A subscriber that comes
//! back behind it reads the changes it missed from its own temporary copy of
//! that slot (`pg_copy_logical_replication_slot`), in its own replication
//! session, so the live stream and the other subscribers are not delayed.
//!
//! 1. Preparation copies the main slot. The copy decodes only commits after
//!    its confirmed position, so it must not have confirmed beyond the
//!    subscriber's position. Otherwise the history is gone, and only that
//!    subscriber resets or fails, as its recovery setting says.
//! 2. The read starts at the subscriber's position and decodes with the
//!    source's own decoder, publication and limits, so it emits what the
//!    live source emitted for the same WAL.
//! 3. It stops at the live source's furthest emission when the session
//!    started. The subscriber's pipe was switched on before then, so every
//!    later change reaches it live. The change at that position (or a final
//!    progress record) carries the live source's own number; the changes
//!    before it are numbered between the subscriber's saved number and that
//!    one. Every later live change is numbered above it.
//! 4. The temporary copy ends with the session.

use super::snapshot::{with_activation, Activation};
use crate::{
    changes::{Bound, ChangeEmission},
    live::{Emitted, Shared},
    transactions::TransactionEmission,
    worker::decoder_resume,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_plugin_sdk::contracts::{
    BootstrapPreparation, BootstrapSnapshot, BootstrapState, BootstrapWatermark, ChangeEnvelope,
    ComponentId, SourceCatchUp, SourceProgressKey, SourceProgressView, StreamId,
};
use drasi_plugin_sdk::{DurableBootstrapProvider, SubscriberScope};
use drasi_postgres_common::{
    capture::{
        changes::{change_position, compare_change_positions, ChangePosition},
        connect, ensure_binding, ensure_retained, field, quote_literal, read_position,
        source_binding, start_streaming, validate_managed_slot, Connection, Decoded, Position,
        PostgresTransactionConfig, Transactions,
    },
    connection::parse_lsn,
    pgoutput::PgOutputDecoder,
    protocol::BackendMessage,
    types::StandbyStatusUpdate,
};
use std::{
    collections::VecDeque,
    sync::{atomic::AtomicU64, Arc, Mutex},
};

/// Offset of the WAL payload in an XLogData (`w`) message.
const XLOG_DATA_HEADER: usize = 25;
/// Length of a primary keepalive (`k`) message.
const KEEPALIVE_LEN: usize = 18;

/// The subscriber's saved position, in the source's format.
#[derive(Clone)]
enum After {
    Changes(ChangePosition),
    Transactions(Position),
}

impl After {
    fn parse(rows: bool, after: &SourceCatchUp) -> Result<Self> {
        let bytes = after
            .position
            .as_deref()
            .context("PostgreSQL catch-up requires the subscriber's saved position")?;
        if rows {
            let position: ChangePosition = serde_json::from_slice(bytes)?;
            position.validate()?;
            anyhow::ensure!(
                position.sequence == after.sequence,
                "PostgreSQL catch-up position does not match its number"
            );
            Ok(Self::Changes(position))
        } else {
            let position: Position = serde_json::from_slice(bytes)?;
            anyhow::ensure!(
                position.version == 1 && position.commit_lsn == after.sequence,
                "PostgreSQL catch-up position does not match its number"
            );
            Ok(Self::Transactions(position))
        }
    }

    fn binding(&self) -> [u8; 32] {
        match self {
            Self::Changes(position) => position.binding,
            Self::Transactions(position) => position.binding,
        }
    }

    fn slot(&self) -> Option<&str> {
        match self {
            Self::Changes(position) => position.managed_slot.as_deref(),
            Self::Transactions(position) => position.managed_slot.as_deref(),
        }
    }

    /// The commit decoding resumes at.
    fn resume(&self) -> u64 {
        match self {
            Self::Changes(position) => position.commit_lsn,
            Self::Transactions(position) => position.commit_lsn,
        }
    }

    /// The position the slot may have confirmed at most.
    fn feedback(&self) -> u64 {
        match self {
            Self::Changes(position) => position.resume_floor(),
            Self::Transactions(position) => position.commit_lsn,
        }
    }

    fn partial(&self) -> bool {
        matches!(self, Self::Changes(position) if !position.complete())
    }

    /// Whether the live source emitted anything after this position.
    fn behind(&self, emitted: &Emitted) -> Result<bool> {
        Ok(match self {
            Self::Changes(position) => match &emitted.change {
                Some(change) => {
                    compare_change_positions(change, position)? == std::cmp::Ordering::Greater
                }
                None => false,
            },
            Self::Transactions(position) => emitted.lsn > position.commit_lsn,
        })
    }
}

/// A prepared catch-up session.
enum Session {
    /// The live source has emitted nothing after the subscriber's position.
    Current,
    /// A temporary copy that retains the subscriber's position.
    Copy(Box<Reader>),
}

/// Answers one returning subscriber's catch-up request. Opened by the
/// source's coordinator, which shares the live source's furthest emission.
pub(crate) struct PostgresCatchUp {
    source: ComponentId,
    stream: StreamId,
    config: PostgresTransactionConfig,
    progress: SourceProgressView,
    activation: Option<Activation>,
    shared: Arc<Shared>,
    /// The source's own port view, where a source that has not started yet
    /// will resume.
    source_view: Option<SourceProgressView>,
    rows: bool,
    /// Whether the source started from a coordinated snapshot: its
    /// positions name its managed main slot.
    coordinated: bool,
    request: SourceCatchUp,
    scope: SubscriberScope,
    session: Mutex<Option<Session>>,
    watermark: Arc<Mutex<Option<BootstrapWatermark>>>,
}

impl PostgresCatchUp {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        source: ComponentId,
        stream: StreamId,
        mut config: PostgresTransactionConfig,
        progress: SourceProgressView,
        activation: Option<Activation>,
        shared: Arc<Shared>,
        source_view: Option<SourceProgressView>,
        rows: bool,
        coordinated: bool,
        request: SourceCatchUp,
        scope: SubscriberScope,
    ) -> Result<Self> {
        config.resolve(progress.graph_id(), &source)?;
        if coordinated {
            config.validate_coordinated()?;
        } else {
            config.validate()?;
        }
        anyhow::ensure!(
            request.source == source,
            "PostgreSQL catch-up request names another source"
        );
        Ok(Self {
            source,
            stream,
            config,
            progress,
            activation,
            shared,
            source_view,
            rows,
            coordinated,
            request,
            scope,
            session: Mutex::new(None),
            watermark: Arc::new(Mutex::new(None)),
        })
    }

    /// Where the source emits from: its furthest emission while it runs.
    /// Before it starts, where it will resume (its view's oldest position)
    /// and the numbers it will use (above its view's reserved floor); `None`
    /// when its view records no position yet, so it will resume at or before
    /// every subscriber.
    fn emitted(&self) -> Result<Option<Emitted>> {
        if let Some(emitted) = self.shared.emitted() {
            return Ok(Some(emitted));
        }
        let Some(view) = &self.source_view else {
            return Ok(None);
        };
        let progress = view.snapshot()?;
        let floor = progress
            .checkpoints
            .get(&SourceProgressKey::Stream(self.stream.clone()))
            .map_or(0, |reserved| reserved.sequence)
            .max(
                progress
                    .transport_sequences
                    .get(&self.stream)
                    .copied()
                    .unwrap_or(0),
            );
        Ok(if self.rows {
            change_position(&progress, &self.source)?.map(|change| Emitted {
                lsn: change.commit_lsn,
                sequence: change.sequence.max(floor),
                change: Some(change),
            })
        } else {
            read_position(&progress, &self.source)?.map(|position| Emitted {
                change: None,
                lsn: position.commit_lsn,
                sequence: position.commit_lsn,
            })
        })
    }

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock_recover()
    }

    /// The subscriber's own position, as the handover when nothing is read.
    fn unchanged(&self) -> BootstrapWatermark {
        BootstrapWatermark {
            producer: None,
            stream: self.stream.clone(),
            source_id: Some(self.source.clone()),
            sequence: self.request.sequence,
            position: self.request.position.clone(),
        }
    }

    async fn open(&self, after: &After, emitted: Emitted) -> Result<Option<Reader>> {
        let base = with_activation(&self.config, self.activation.as_ref());
        // A coordinated source's positions name its managed main slot; any
        // other source streams from its configured slot.
        let (main, config) = if self.coordinated {
            let main = after
                .slot()
                .context("PostgreSQL catch-up requires a position on the source's managed slot")?
                .to_owned();
            validate_managed_slot(base.managed_prefix()?, &main)?;
            let config = base.with_active_slot(main.clone(), 0);
            (main, config)
        } else {
            (base.slot_name().to_owned(), base.clone())
        };
        anyhow::ensure!(!main.is_empty(), "PostgreSQL catch-up has no slot to copy");
        let mut connection = connect(&config).await?;
        let (keys, binding) =
            source_binding(&mut connection, &config, &self.source, &self.stream).await?;
        ensure_binding(after.binding(), binding)?;
        let copy = format!(
            "{}_{}",
            base.managed_prefix().unwrap_or("drasi_copy"),
            uuid::Uuid::new_v4().simple()
        );
        connection
            .query_rows(
                format!(
                    "SELECT slot_name::text FROM pg_copy_logical_replication_slot({}, {}, true)",
                    quote_literal(&main),
                    quote_literal(&copy)
                ),
                config.max_protocol_bytes,
            )
            .await
            .with_context(|| format!("cannot copy replication slot {main}"))?;
        let rows = connection
            .query_rows(
                format!(
                    "SELECT coalesce(restart_lsn::text, ''), coalesce(confirmed_flush_lsn::text, '') \
                     FROM pg_replication_slots WHERE slot_name = {}",
                    quote_literal(&copy)
                ),
                config.max_protocol_bytes,
            )
            .await?;
        let [row] = rows.as_slice() else {
            anyhow::bail!("PostgreSQL did not keep the temporary slot copy {copy}");
        };
        let (retained, confirmed) = (field(row, 0)?, field(row, 1)?);
        if retained.is_empty() || confirmed.is_empty() {
            log::warn!("PostgreSQL slot copy {copy} retains no WAL");
            return Ok(None);
        }
        if let Err(error) = ensure_retained(
            parse_lsn(&retained)?,
            parse_lsn(&confirmed)?,
            after.resume(),
            after.feedback(),
        ) {
            log::warn!(
                "PostgreSQL catch-up for {} is unavailable: {error:#}",
                self.source
            );
            return Ok(None);
        }
        log::info!(
            "PostgreSQL catch-up for {} reads its temporary copy {copy} of {main} from {} to {}",
            self.progress.component_id(),
            drasi_postgres_common::connection::format_lsn(after.resume()),
            drasi_postgres_common::connection::format_lsn(emitted.lsn)
        );
        let transactions = Transactions::new(
            PgOutputDecoder::strict(config.max_protocol_bytes),
            keys,
            self.source.clone(),
            binding,
            self.coordinated.then_some(main),
            decoder_resume(after.resume(), after.partial())?,
            !config.tables.is_empty(),
        );
        let output = match after {
            After::Changes(position) => {
                let bound = emitted
                    .change
                    .clone()
                    .context("the live PostgreSQL source recorded no change position")?;
                Output::Changes(
                    ChangeEmission::new(
                        self.stream.clone(),
                        Some(position.clone()),
                        position.sequence,
                        position.feedback_lsn(),
                        Arc::new(AtomicU64::new(position.sequence)),
                        config.transactions(),
                    )
                    .catching_up(Bound::new(bound, emitted.sequence)),
                )
            }
            After::Transactions(_) => Output::Transactions {
                emission: TransactionEmission::new(
                    self.source.clone(),
                    self.stream.clone(),
                    config.transactions(),
                    Arc::new(AtomicU64::new(self.request.sequence)),
                ),
                last: None,
                reached: false,
            },
        };
        Ok(Some(Reader {
            connection,
            config: config.with_active_slot(copy, 0),
            resume: after.resume(),
            feedback: after.feedback(),
            bound: emitted.lsn,
            transactions,
            output,
            queue: VecDeque::new(),
            done: false,
            source: self.source.clone(),
            stream: self.stream.clone(),
            unchanged: self.unchanged(),
            watermark: self.watermark.clone(),
        }))
    }
}

#[async_trait::async_trait]
impl DurableBootstrapProvider for PostgresCatchUp {
    fn validate_subscriber_scope(
        &self,
        instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> Result<()> {
        self.scope
            .validate(instance_id, graph_id, component_id, "PostgreSQL catch-up")
    }

    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }

    /// Copies the main slot, unless the live source has emitted nothing
    /// after the subscriber's position. `ResetRequired` when the copy no
    /// longer retains that position.
    async fn prepare(&self, _state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        // A subscriber that saved no position yet never received a change:
        // nothing says where its missed changes begin.
        if self.request.position.is_none() {
            log::warn!(
                "subscriber {} saved no PostgreSQL position for {}; it cannot catch up",
                self.progress.component_id(),
                self.source
            );
            return Ok(BootstrapPreparation::ResetRequired);
        }
        let after = After::parse(self.rows, &self.request)?;
        let session = match self.emitted()? {
            Some(emitted) if after.behind(&emitted)? => {
                let opened = tokio::time::timeout(
                    self.config.timeout().saturating_mul(2),
                    self.open(&after, emitted),
                )
                .await
                .context("PostgreSQL catch-up preparation timed out")??;
                match opened {
                    Some(reader) => Session::Copy(Box::new(reader)),
                    None => return Ok(BootstrapPreparation::ResetRequired),
                }
            }
            _ => Session::Current,
        };
        *Self::lock(&self.session) = Some(session);
        Ok(BootstrapPreparation::Ready)
    }

    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }

    /// The changes after the subscriber's position, up to the live source's
    /// furthest emission.
    async fn snapshot(&self, _state: Option<&dyn BootstrapState>) -> Result<BootstrapSnapshot> {
        let session = Self::lock(&self.session)
            .take()
            .context("PostgreSQL catch-up was not prepared")?;
        let mut reader = match session {
            Session::Current => {
                *Self::lock(&self.watermark) = Some(self.unchanged());
                return Ok(BootstrapSnapshot {
                    changes: Box::pin(futures::stream::empty()),
                    watermarks: Vec::new(),
                });
            }
            Session::Copy(reader) => reader,
        };
        tokio::time::timeout(
            self.config.timeout(),
            start_streaming(&mut reader.connection, &reader.config, reader.resume),
        )
        .await
        .context("PostgreSQL catch-up start timed out")??;
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::try_unfold(
                reader,
                |mut reader| async move {
                    reader
                        .next()
                        .await
                        .map(|item| item.map(|item| (item, reader)))
                },
            )),
            watermarks: Vec::new(),
        })
    }

    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        Ok(vec![Self::lock(&self.watermark)
            .clone()
            .context("PostgreSQL catch-up did not complete")?])
    }

    /// The subscriber's saved handover is unchanged.
    fn completion_state(&self) -> Result<Option<Bytes>> {
        Ok(None)
    }

    /// The copy belongs to the read's connection, which the host drops
    /// before stopping; PostgreSQL drops a temporary slot with its session.
    async fn stop(&self) -> Result<()> {
        Self::lock(&self.session).take();
        Ok(())
    }
}

enum Output {
    Changes(ChangeEmission),
    Transactions {
        emission: TransactionEmission,
        /// The last commit emitted.
        last: Option<u64>,
        reached: bool,
    },
}

struct Reader {
    connection: Connection,
    /// Streams the temporary copy.
    config: PostgresTransactionConfig,
    resume: u64,
    feedback: u64,
    /// The live source's furthest commit when the session started.
    bound: u64,
    transactions: Transactions,
    output: Output,
    queue: VecDeque<drasi_plugin_sdk::contracts::OutputEnvelope>,
    done: bool,
    source: ComponentId,
    stream: StreamId,
    unchanged: BootstrapWatermark,
    watermark: Arc<Mutex<Option<BootstrapWatermark>>>,
}

impl Reader {
    async fn next(&mut self) -> Result<Option<ChangeEnvelope>> {
        loop {
            if let Some(output) = self.queue.pop_front() {
                return Ok(Some(output.envelope));
            }
            if self.done {
                *PostgresCatchUp::lock(&self.watermark) = Some(self.watermark()?);
                return Ok(None);
            }
            let message = match tokio::time::timeout(
                self.config.feedback_interval(),
                self.connection.read_replication_message(),
            )
            .await
            {
                Ok(message) => message?,
                // Quiet: ask the server where its WAL ends.
                Err(_) => {
                    self.status(true).await?;
                    continue;
                }
            };
            match message {
                BackendMessage::CopyData(data) => match data.first() {
                    Some(b'w') => {
                        anyhow::ensure!(
                            data.len() > XLOG_DATA_HEADER,
                            "truncated PostgreSQL XLogData"
                        );
                        self.handle(&data[XLOG_DATA_HEADER..])?;
                    }
                    Some(b'k') => {
                        anyhow::ensure!(
                            data.len() == KEEPALIVE_LEN,
                            "invalid PostgreSQL keepalive"
                        );
                        let mut wal_end = [0; 8];
                        wal_end.copy_from_slice(&data[1..9]);
                        // Every commit before the WAL end was sent.
                        let sent = u64::from_be_bytes(wal_end).saturating_sub(1);
                        if sent >= self.bound && !self.transactions.in_transaction() {
                            self.finish()?;
                        }
                        // Answer, so the server reports its WAL end again
                        // once it is idle.
                        self.status(false).await?;
                    }
                    _ => anyhow::bail!("unknown PostgreSQL CopyData frame"),
                },
                BackendMessage::NoticeResponse(notice) => {
                    log::info!("PostgreSQL: {}", notice.message)
                }
                BackendMessage::ErrorResponse(error) => {
                    return Err(anyhow::Error::new(error).context("PostgreSQL catch-up failed"))
                }
                message => {
                    anyhow::bail!("unexpected PostgreSQL replication message: {message:?}")
                }
            }
        }
    }

    async fn status(&mut self, reply_requested: bool) -> Result<()> {
        tokio::time::timeout(
            self.config.timeout(),
            self.connection.send_standby_status(StandbyStatusUpdate {
                write_lsn: self.feedback,
                flush_lsn: self.feedback,
                apply_lsn: self.feedback,
                reply_requested,
            }),
        )
        .await
        .context("PostgreSQL catch-up feedback timed out")?
    }

    fn handle(&mut self, payload: &[u8]) -> Result<()> {
        let Some(decoded) = self.transactions.decode(payload)? else {
            return Ok(());
        };
        let transactions = &self.transactions;
        match (decoded, &mut self.output) {
            (Decoded::Begin(info), _) if info.commit_lsn > self.bound => {
                self.finish()?;
                return Ok(());
            }
            (Decoded::Begin(info), Output::Changes(rows)) => rows.begin(&info)?,
            (Decoded::Begin(_), Output::Transactions { emission, .. }) => emission.begin()?,
            (Decoded::Changes(changes), Output::Changes(rows)) => {
                rows.push(changes, transactions, &mut self.queue)?
            }
            (Decoded::Changes(changes), Output::Transactions { emission, .. }) => {
                emission.push(changes)?
            }
            (Decoded::Commit(info), Output::Changes(rows)) => {
                rows.commit(&info, false, transactions, &mut self.queue)?
            }
            (
                Decoded::Commit(info),
                Output::Transactions {
                    emission,
                    last,
                    reached,
                },
            ) => {
                let mut envelope = emission.commit(
                    info.commit_lsn,
                    info.commit_timestamp,
                    false,
                    transactions.binding,
                    transactions.managed_slot.as_deref(),
                )?;
                if info.commit_lsn == self.bound {
                    *reached = true;
                    // The live source emitted an empty commit here.
                    if envelope.is_none() {
                        envelope = Some(emission.progress(
                            info.commit_lsn,
                            info.commit_timestamp,
                            transactions.binding,
                            transactions.managed_slot.as_deref(),
                        )?);
                    }
                }
                if let Some(envelope) = envelope {
                    *last = Some(info.commit_lsn);
                    self.queue.push_back(envelope);
                }
            }
        }
        self.done |= match &self.output {
            Output::Changes(rows) => rows.reached(),
            Output::Transactions { reached, .. } => *reached,
        };
        Ok(())
    }

    /// Nothing more up to the bound: end at the live source's position.
    fn finish(&mut self) -> Result<()> {
        self.done = true;
        let timestamp = chrono::Utc::now();
        match &mut self.output {
            Output::Changes(rows) => {
                if let Some(record) = rows.finish(timestamp, &self.transactions)? {
                    self.queue.push_back(record);
                }
            }
            Output::Transactions {
                emission,
                last,
                reached,
            } => {
                if !*reached && last.is_none_or(|last| last < self.bound) {
                    *reached = true;
                    *last = Some(self.bound);
                    self.queue.push_back(emission.progress(
                        self.bound,
                        timestamp,
                        self.transactions.binding,
                        self.transactions.managed_slot.as_deref(),
                    )?);
                }
            }
        }
        Ok(())
    }

    /// The last position emitted, or the subscriber's own when nothing was.
    fn watermark(&self) -> Result<BootstrapWatermark> {
        let (sequence, position) = match &self.output {
            Output::Changes(rows) => match rows.last() {
                Some(last) => (last.sequence, serde_json::to_vec(last)?),
                None => return Ok(self.unchanged.clone()),
            },
            Output::Transactions { last, .. } => match last {
                Some(lsn) => (
                    *lsn,
                    serde_json::to_vec(&Position {
                        version: 1,
                        binding: self.transactions.binding,
                        commit_lsn: *lsn,
                        managed_slot: self.transactions.managed_slot.clone(),
                    })?,
                ),
                None => return Ok(self.unchanged.clone()),
            },
        };
        Ok(BootstrapWatermark {
            producer: None,
            stream: self.stream.clone(),
            source_id: Some(self.source.clone()),
            sequence,
            position: Some(Bytes::from(position)),
        })
    }
}
