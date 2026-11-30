// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A returning subscriber's catch-up: a second, finite binlog reader from the
//! position the subscriber saved.
//!
//! The reader runs beside the source's live reader and never touches it: it
//! registers no replica (the server ends its dump at the end of the binlog),
//! so the live reader's dump thread, its position and the other subscribers
//! are untouched. It reads with the live reader's own decoder and DDL policy
//! up to the binlog head it read when it started, and replays every
//! committed transaction after the saved position, in binlog order, as the
//! live source emitted it. Its handover is the last transaction it replayed.
//! When the server no longer retains the saved position, only that
//! subscriber resets or fails, as its recovery policy says.

use super::{
    catalog, errors, field, open_decoder_with, read_live, retained, DecoderStart, Position,
    Profile, Scope, StartPoint, Worker,
};
use crate::replication::{connection::Connection, file_number, MySqlConfig, MySqlOutput};
use anyhow::{Context, Result};
use bytes::Bytes;
use drasi_contracts::{
    pause::PauseControl, BootstrapPreparation, BootstrapWatermark, ChangeEnvelope, ComponentId,
    ComputationBootstrapSnapshot, SourceCatchUp, SourceProgressView, StreamId,
};
use std::{
    collections::VecDeque,
    sync::{atomic::AtomicU64, Arc, Mutex},
};

/// One subscriber's catch-up session.
pub struct MySqlCatchUp {
    source: ComponentId,
    stream: StreamId,
    config: MySqlConfig,
    progress: SourceProgressView,
    after: SourceCatchUp,
    activation: Option<crate::replication::ActivationCredentials>,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    /// The subscriber's saved cursor, once `prepare` found it retained.
    prepared: Mutex<Option<Position>>,
    reader: tokio::sync::Mutex<Option<Reader>>,
    handover: Mutex<Option<BootstrapWatermark>>,
}

struct Reader {
    worker: Worker,
    /// The binlog head when the read started: file number and offset.
    head: (u32, u32),
    after: SourceCatchUp,
    subscriber: ComponentId,
    replayed: u64,
}

impl Reader {
    /// Whether the reader is between transactions at or past the head.
    fn reached(&self) -> Result<bool> {
        let decoder = &self.worker.decoder;
        if !decoder.ready() || !decoder.at_boundary() {
            return Ok(false);
        }
        let (file, offset) = decoder.position();
        let number = file_number(file)?;
        Ok(number > self.head.0 || (number == self.head.0 && offset >= self.head.1))
    }

    /// The last transaction replayed, or the saved position when there was
    /// none.
    fn handover(&self, source: &ComponentId, stream: &StreamId) -> Result<BootstrapWatermark> {
        let last = self
            .worker
            .decoder
            .resume_point()
            .and_then(|resume| resume.anchor.as_ref());
        let (sequence, position) = match last {
            Some(anchor) if anchor.sequence()? > self.after.sequence => {
                (anchor.sequence()?, Bytes::from(serde_json::to_vec(anchor)?))
            }
            _ => (
                self.after.sequence,
                self.after
                    .position
                    .clone()
                    .context("MySQL catch-up has no saved position")?,
            ),
        };
        Ok(BootstrapWatermark {
            producer: None,
            stream: stream.clone(),
            source_id: Some(source.clone()),
            sequence,
            position: Some(position),
        })
    }
}

impl Shared {
    fn take_prepared(&self) -> Result<Position> {
        self.prepared
            .lock()
            .map_err(|_| anyhow::anyhow!("MySQL catch-up preparation poisoned"))?
            .take()
            .context("MySQL catch-up requires preparation")
    }
}

/// Where a saved cursor resumes: after a snapshot boundary, or at its
/// transaction, which is re-read and compared.
fn resume_offset(position: &Position) -> u32 {
    if position.version == 2 {
        position.end
    } else {
        position.start
    }
}

/// The bootstrap of a new subscriber of a source that starts from a binlog
/// position: it takes no snapshot and starts with the live stream.
pub fn live_start() -> ComputationBootstrapSnapshot {
    ComputationBootstrapSnapshot {
        changes: Box::pin(futures_util::stream::empty()),
        watermarks: Vec::new(),
    }
}

impl MySqlCatchUp {
    /// `progress` is the returning subscriber's progress and `after` its
    /// saved checkpoint for `source`.
    pub fn new(
        source: ComponentId,
        stream: StreamId,
        config: MySqlConfig,
        progress: SourceProgressView,
        after: SourceCatchUp,
    ) -> Result<Self> {
        config.validate()?;
        anyhow::ensure!(
            config.output == MySqlOutput::Transactions && config.replay.is_some(),
            "MySQL catch-up requires whole transactions with replay"
        );
        anyhow::ensure!(
            after.source == source,
            "MySQL catch-up position belongs to another source"
        );
        Ok(Self {
            source,
            stream,
            config,
            progress,
            after,
            activation: None,
            shared: Arc::new(Shared::default()),
        })
    }

    /// Connect with the paired source's current activation credentials.
    pub fn with_activation(
        mut self,
        activation: crate::replication::ActivationCredentials,
    ) -> Self {
        self.activation = Some(activation);
        self
    }

    pub fn validate_query_scope(
        &self,
        _instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> Result<()> {
        anyhow::ensure!(
            self.progress.graph_id() == graph_id && self.progress.component_id() == component_id,
            "MySQL catch-up belongs to another graph or query"
        );
        Ok(())
    }

    pub fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }

    fn connection_config(&self) -> MySqlConfig {
        crate::replication::with_activation(&self.config, self.activation.as_ref())
    }

    /// The saved cursor, which must match its declared sequence.
    fn cursor(&self) -> Result<Position> {
        let bytes = self
            .after
            .position
            .as_deref()
            .context("MySQL catch-up has no saved cursor")?;
        anyhow::ensure!(
            bytes.len() <= drasi_contracts::MAX_SOURCE_POSITION_BYTES,
            "MySQL catch-up cursor exceeds the supported position limit"
        );
        let position: Position = serde_json::from_slice(bytes)?;
        anyhow::ensure!(
            position.sequence()? == self.after.sequence,
            "MySQL catch-up cursor does not match its sequence"
        );
        Ok(position)
    }

    /// The binding of the source's cursors in the subscriber's graph, from
    /// the current catalog.
    fn binding(&self, config: &MySqlConfig, found: &catalog::Inspection) -> Result<[u8; 32]> {
        Scope(Some((
            self.progress.graph_id().to_owned(),
            self.source.as_str().to_owned(),
        )))
        .binding(
            config,
            &found.server,
            &found.tables,
            &self.source,
            &self.stream,
            false,
        )
    }

    /// Checks the saved cursor against the current catalog and the binlogs
    /// the server retains. A position the server no longer retains is
    /// `ResetRequired`: only this subscriber resets or fails. So is a
    /// subscriber of a source started from a position that saved no cursor
    /// yet: nothing says where its missed changes begin.
    pub async fn prepare(&self) -> Result<BootstrapPreparation> {
        if self.after.position.is_none() {
            log::warn!(
                "subscriber {} saved no MySQL cursor for {}; it cannot catch up",
                self.progress.component_id(),
                self.source
            );
            return Ok(BootstrapPreparation::ResetRequired);
        }
        let position = self.cursor()?;
        let config = self.connection_config();
        let mut connection = Connection::connect(
            &config.connection,
            config.max_protocol_bytes.get(),
            config.timeout(),
        )
        .await?;
        let checked = async {
            let found =
                catalog::inspect_profile(&mut connection, &config, Profile::Transactional).await?;
            if position.binding != self.binding(&config, &found)? {
                return Err(errors::schema_changed(
                    "the saved MySQL cursor is bound to different selected tables, keys or \
                     binding format",
                ));
            }
            let logs = connection.query("SHOW BINARY LOGS").await?;
            retained(&logs, &position.file, resume_offset(&position))
        }
        .await;
        close(connection).await;
        if !checked? {
            log::warn!(
                "MySQL binlog {} at {} is no longer retained; subscriber {} cannot catch up with {}",
                position.file,
                resume_offset(&position),
                self.progress.component_id(),
                self.source
            );
            return Ok(BootstrapPreparation::ResetRequired);
        }
        *self
            .shared
            .prepared
            .lock()
            .map_err(|_| anyhow::anyhow!("MySQL catch-up preparation poisoned"))? = Some(position);
        Ok(BootstrapPreparation::Ready)
    }

    /// Opens the second reader at the saved cursor and streams every
    /// committed transaction after it up to the binlog head read now.
    pub async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        let position = self.shared.take_prepared()?;
        let config = self.connection_config();
        let mut connection = Connection::connect(
            &config.connection,
            config.max_protocol_bytes.get(),
            config.timeout(),
        )
        .await?;
        let sequence = Arc::new(AtomicU64::new(
            self.progress
                .snapshot()?
                .transport_sequences
                .get(&self.stream)
                .copied()
                .unwrap_or(0),
        ));
        let opened = async {
            let found =
                catalog::inspect_profile(&mut connection, &config, Profile::Transactional).await?;
            let binding = self.binding(&config, &found)?;
            if position.binding != binding {
                return Err(errors::schema_changed(
                    "the saved MySQL cursor is bound to different selected tables, keys or \
                     binding format",
                ));
            }
            let statement = if connection.version >= (8, 4, 0) {
                "SHOW BINARY LOG STATUS"
            } else {
                "SHOW MASTER STATUS"
            };
            let rows = connection.query(statement).await?;
            let [row] = rows.values.as_slice() else {
                anyhow::bail!("MySQL binary log is unavailable");
            };
            let head = (file_number(field(row, 0)?)?, field(row, 1)?.parse()?);
            let logs = connection.query("SHOW BINARY LOGS").await?;
            super::ensure_retained(
                &self.source,
                &logs,
                &position.file,
                resume_offset(&position),
            )?;
            let start = if position.version == 2 {
                StartPoint::History {
                    file: position.file.clone(),
                    boundary: position.end,
                    digest: position.digest,
                    confirmed: position.sequence()?,
                }
            } else {
                StartPoint::Binlog {
                    file: position.file.clone(),
                    offset: position.start,
                    anchor: Some(position.clone()),
                }
            };
            let decoder = open_decoder_with(
                &mut connection,
                &config,
                DecoderStart {
                    source: &self.source,
                    stream: &self.stream,
                    tables: found.tables.clone(),
                    skipped: found.skipped.clone(),
                    binding,
                    sequence: &sequence,
                    positional: false,
                    point: &start,
                    finite: true,
                },
                false,
            )
            .await?;
            Ok((found.server, binding, start, decoder, head))
        }
        .await;
        let (server, binding, start, decoder, head) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                close(connection).await;
                return Err(error);
            }
        };
        let worker = Worker {
            positional: false,
            profile: Profile::Transactional,
            scope: Scope(Some((
                self.progress.graph_id().to_owned(),
                self.source.as_str().to_owned(),
            ))),
            schema: Arc::new(crate::replication::schema::Publication::default()),
            server,
            connection: Some(connection),
            decoder,
            start,
            source: self.source.clone(),
            binding,
            progress: None,
            stream: self.stream.clone(),
            sequence,
            generation: 0,
            confirmed: 0,
            output: VecDeque::new(),
            pause: PauseControl::new().gate(),
            reconnect_budget_ms: Arc::new(AtomicU64::new(0)),
            status: None,
            buffered: VecDeque::new(),
            buffered_bytes: 0,
            config,
        };
        *self.shared.reader.lock().await = Some(Reader {
            worker,
            head,
            after: self.after.clone(),
            subscriber: self.progress.component_id().clone(),
            replayed: 0,
        });
        let context = (
            self.shared.clone(),
            self.source.clone(),
            self.stream.clone(),
        );
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures_util::stream::try_unfold(
                context,
                |context| async move {
                    let record = next(&context.0, &context.1, &context.2).await?;
                    Ok(record.map(|record| (record, context)))
                },
            )),
            watermarks: Vec::new(),
        })
    }

    /// The handover: the last transaction replayed.
    pub fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        let handover = self
            .shared
            .handover
            .lock()
            .map_err(|_| anyhow::anyhow!("MySQL catch-up handover poisoned"))?
            .take()
            .context("MySQL catch-up did not reach the binlog head")?;
        Ok(vec![handover])
    }

    /// Closes the second reader, if it is still open.
    pub async fn stop(&self) -> Result<()> {
        if let Some(mut reader) = self.shared.reader.lock().await.take() {
            reader.worker.drain().await;
        }
        Ok(())
    }
}

/// The next replayed transaction, or `None` once the reader reached the head
/// and recorded the handover.
async fn next(
    shared: &Shared,
    source: &ComponentId,
    stream: &StreamId,
) -> Result<Option<ChangeEnvelope>> {
    let mut guard = shared.reader.lock().await;
    loop {
        let reader = guard.as_mut().context("MySQL catch-up was stopped")?;
        if let Some(output) = reader.worker.output.pop_front() {
            reader.replayed += 1;
            return Ok(Some(output.envelope));
        }
        if reader.reached()? {
            let handover = reader.handover(source, stream)?;
            log::info!(
                "MySQL subscriber {} caught up with {source} from {} to {}: {} transactions",
                reader.subscriber,
                reader.after.sequence,
                handover.sequence,
                reader.replayed
            );
            if let Some(mut reader) = guard.take() {
                reader.worker.drain().await;
            }
            *shared
                .handover
                .lock()
                .map_err(|_| anyhow::anyhow!("MySQL catch-up handover poisoned"))? = Some(handover);
            return Ok(None);
        }
        let window = reader.worker.config.timeout();
        let frame = read_live(&mut reader.worker.connection, window).await?;
        reader.worker.process(frame).await?;
    }
}

async fn close(connection: Connection) {
    if let Err(error) = connection.close().await {
        log::debug!("MySQL catch-up connection close reported: {error:#}");
    }
}
