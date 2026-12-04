// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Preparing an activation: the replication connection, its start point and
//! the binary log decoder.

use super::*;

impl MySqlBinlogCapture {
    pub(super) async fn prepare(
        &self,
        snapshot: Option<Arc<SourceProgressSnapshot>>,
    ) -> Result<Worker> {
        let config = self.activation_config();
        let progress = self
            .progress
            .as_ref()
            .map(SourceProgressView::subscribe)
            .transpose()?;
        let mut connection = Connection::connect(
            &config.connection,
            config.max_protocol_bytes.get(),
            config.timeout(),
        )
        .await?;
        let prepared = self
            .prepare_connection(&config, &mut connection, snapshot.as_deref())
            .await;
        match prepared {
            Ok(prepared) => Ok(Worker {
                positional: self.positional,
                profile: self.profile(),
                scope: self.scope(),
                schema: self.schema.clone(),
                server: prepared.server,
                connection: Some(connection),
                decoder: prepared.decoder,
                start: prepared.start,
                binding: prepared.binding,
                confirmed: prepared.confirmed,
                source: self.descriptor.id().clone(),
                progress,
                stream: self.stream.clone(),
                sequence: self.sequence.clone(),
                generation: snapshot.map_or(0, |snapshot| snapshot.reset_generation),
                output: VecDeque::new(),
                pause: self.pause.gate(),
                reconnect_budget_ms: self.reconnect_budget_ms.clone(),
                status: self.status.clone(),
                buffered: VecDeque::new(),
                buffered_bytes: 0,
                config,
            }),
            Err(error) => match connection.close().await {
                Ok(()) => Err(error),
                Err(cleanup) => Err(OperationFailures::new(
                    "MySQL preparation and socket cleanup failed",
                    vec![error, cleanup],
                )
                .into()),
            },
        }
    }

    pub(super) async fn prepare_connection(
        &self,
        config: &MySqlConfig,
        connection: &mut Connection,
        snapshot: Option<&SourceProgressSnapshot>,
    ) -> Result<Prepared> {
        let found = catalog::inspect_profile(connection, config, self.profile()).await?;
        let (server, tables) = (found.server.clone(), found.tables.clone());
        if self.positional {
            self.schema.capture_positional(&tables)?;
        } else {
            self.schema.capture(&tables)?;
        }
        let binding = self.scope().binding(
            config,
            &server,
            &tables,
            self.descriptor.id(),
            &self.stream,
            self.positional,
        )?;
        let anchor = self.anchor(snapshot, binding)?;
        let confirmed = anchor
            .as_ref()
            .map(Position::sequence)
            .transpose()?
            .unwrap_or(0);
        if let Some(transport) =
            snapshot.and_then(|snapshot| snapshot.transport_sequences.get(&self.stream))
        {
            self.sequence.fetch_max(*transport, Ordering::Relaxed);
        }
        let gtid = match (&anchor, &config.start) {
            (None, MySqlStartPosition::Gtid { set }) => Some(set.clone()),
            _ => None,
        };
        let (file, offset) = match &anchor {
            Some(position) => (
                position.file.clone(),
                if position.version == 2 {
                    position.end
                } else {
                    position.start
                },
            ),
            None => configured_start(connection, config).await?,
        };
        if gtid.is_none() {
            super::super::file_number(&file)?;
        }
        let logs = connection.query("SHOW BINARY LOGS").await?;
        if gtid.is_none() {
            ensure_retained(self.descriptor.id(), &logs, &file, offset)?;
        }
        if self.positional {
            self.verify_positional_profile(config, &server, &logs, &file, offset, gtid.is_some())
                .await?;
            let (current_server, current_tables) =
                catalog::inspect_positional(connection, config).await?;
            anyhow::ensure!(
                current_server == server
                    && serde_json::to_vec(&current_tables)? == serde_json::to_vec(&tables)?,
                "positional MySQL catalog changed during startup"
            );
        }
        let start = match (&anchor, gtid) {
            (Some(position), _) if position.version == 2 => StartPoint::History {
                file: file.clone(),
                boundary: offset,
                digest: position.digest,
                confirmed,
            },
            (_, Some(set)) => StartPoint::Gtid(set),
            _ => StartPoint::Binlog {
                file: file.clone(),
                offset,
                anchor: anchor.clone().filter(|position| position.version == 1),
            },
        };
        let decoder = open_decoder_with(
            connection,
            config,
            DecoderStart {
                source: self.descriptor.id(),
                stream: &self.stream,
                tables,
                skipped: found.skipped,
                binding,
                sequence: &self.sequence,
                positional: self.positional,
                point: &start,
                finite: false,
            },
            self.config.output == MySqlOutput::Changes,
        )
        .await?;
        Ok(Prepared {
            decoder,
            binding,
            confirmed,
            server,
            start,
        })
    }

    /// The committed position the activation resumes from, checked against
    /// the paired or published snapshot that owns the source's initialization.
    fn anchor(
        &self,
        snapshot: Option<&SourceProgressSnapshot>,
        binding: [u8; 32],
    ) -> Result<Option<Position>> {
        let anchor = snapshot
            .map(|snapshot| checkpoint(snapshot, self.descriptor.id(), binding))
            .transpose()?
            .flatten();
        if let Some(provider) = &self.snapshot {
            provider.validate_live(snapshot.context("MySQL snapshot has no owner")?, binding)?;
        }
        if self.published_snapshot {
            anyhow::ensure!(
                snapshot.is_some_and(|progress| progress.bootstrap_complete) && anchor.is_some(),
                "MySQL initialization has no complete query-owned boundary"
            );
        }
        anyhow::ensure!(
            self.snapshot.is_some()
                || self.published_snapshot
                || anchor.as_ref().is_none_or(|position| position.version == 1),
            "snapshot cursor requires its paired bootstrap provider"
        );
        Ok(anchor)
    }

    pub(super) async fn verify_positional_profile(
        &self,
        config: &MySqlConfig,
        server: &str,
        logs: &super::super::connection::Rows,
        file: &str,
        offset: u32,
        gtid: bool,
    ) -> Result<()> {
        let floor = if gtid {
            None
        } else {
            Some(super::super::file_number(file)?)
        };
        for row in &logs.values {
            let name = field(row, 0)?;
            let number = super::super::file_number(name)?;
            if floor.is_some_and(|floor| number < floor) {
                continue;
            }
            let start = if !gtid && name == file { offset } else { 4 };
            let end: u32 = field(row, 1)?.parse()?;
            let mut connection = Connection::connect(
                &config.connection,
                config.max_protocol_bytes.get(),
                config.timeout(),
            )
            .await?;
            let proof = async {
                anyhow::ensure!(
                    super::super::session::server_id(&mut connection).await? == server,
                    "positional catalog history reached another MySQL server"
                );
                tokio::time::timeout(
                    config.timeout(),
                    Binlog::verify_positional_catalog_history(
                        &mut connection,
                        config,
                        name,
                        start,
                        end,
                    ),
                )
                .await
                .context("positional MySQL catalog history deadline")?
            }
            .await;
            let cleanup = connection.close().await;
            match (proof, cleanup) {
                (Ok(()), Ok(())) => {}
                (Err(error), Ok(())) | (Ok(()), Err(error)) => return Err(error),
                (Err(error), Err(cleanup)) => {
                    return Err(OperationFailures::new(
                        "positional catalog history and close failed",
                        vec![error, cleanup],
                    )
                    .into())
                }
            }
        }
        Ok(())
    }
}

/// The result of preparing a replication connection.
pub(super) struct Prepared {
    pub(super) decoder: Binlog,
    pub(super) binding: [u8; 32],
    pub(super) confirmed: u64,
    pub(super) server: String,
    pub(super) start: StartPoint,
}

/// What a fresh decoder needs besides its configuration.
pub(super) struct DecoderStart<'a> {
    pub(super) source: &'a ComponentId,
    pub(super) stream: &'a StreamId,
    pub(super) tables: Tables,
    pub(super) skipped: std::collections::BTreeSet<String>,
    pub(super) binding: [u8; 32],
    pub(super) sequence: &'a Arc<AtomicU64>,
    pub(super) positional: bool,
    pub(super) point: &'a StartPoint,
    /// A finite reader of retained history: it registers no replica, so it
    /// never replaces the live reader's dump thread, and the server ends the
    /// stream at the end of its binlog.
    pub(super) finite: bool,
}

/// Reads one binlog event, mapping a binlog-dump refusal to its typed
/// permanent failure.
pub(super) async fn read_event(connection: &mut Connection) -> Result<Bytes> {
    connection
        .event()
        .await
        .map_err(errors::classify_dump_error)
}

/// Whether `SHOW BINARY LOGS` lists `file` with at least `offset` bytes.
pub(super) fn retained(
    logs: &super::super::connection::Rows,
    file: &str,
    offset: u32,
) -> Result<bool> {
    let mut retained = false;
    for row in &logs.values {
        if field(row, 0)? == file {
            retained = u64::from(offset) <= field(row, 1)?.parse::<u64>()?;
        }
    }
    Ok(retained)
}

/// Fails with a typed, permanent `PositionUnavailable` when `file` is not
/// retained up to `offset`.
pub(super) fn ensure_retained(
    source: &ComponentId,
    logs: &super::super::connection::Rows,
    file: &str,
    offset: u32,
) -> Result<()> {
    if retained(logs, file, offset)? {
        return Ok(());
    }
    let requested = serde_json::to_vec(&MySqlStartPosition::Position {
        file: file.to_owned(),
        position: offset,
    })?;
    Err(
        anyhow::Error::new(SourceFailure::PositionUnavailable(format!(
            "binlog {file} at {offset} is no longer retained by the server"
        )))
        .context(SourceError::PositionUnavailable {
            source_id: source.clone(),
            requested: Bytes::from(requested),
            earliest_available: None,
        }),
    )
}

/// Starts the binlog dump at `point` and returns a decoder that has seen the
/// stream's format description. The heartbeat period keeps an idle stream
/// observable by the dead-peer watchdog. `row_semantics` is set for sources
/// whose output is row changes.
pub(super) async fn open_decoder_with(
    connection: &mut Connection,
    config: &MySqlConfig,
    start: DecoderStart<'_>,
    row_semantics: bool,
) -> Result<Binlog> {
    connection
        .execute(&format!(
            "SET @master_heartbeat_period={}",
            config.connection.heartbeat_interval_ms.get() * 1_000_000
        ))
        .await?;
    let (file, offset, anchor, history) = match start.point {
        StartPoint::History {
            file,
            boundary,
            digest,
            confirmed,
        } => {
            let mode = if start.finite {
                HistoryMode::Verify
            } else {
                HistoryMode::Live
            };
            let (format, found) =
                Binlog::boundary_identity(connection, config, file, *boundary, mode)
                    .await
                    .map_err(errors::classify_dump_error)?;
            anyhow::ensure!(
                &found == digest,
                "MySQL snapshot history has different contents"
            );
            (file.clone(), *boundary, None, Some((format, *confirmed)))
        }
        StartPoint::Gtid(set) => {
            anyhow::ensure!(
                !start.finite,
                "a finite MySQL reader starts at a file position"
            );
            connection
                .execute("SET @master_binlog_checksum='CRC32'")
                .await?;
            connection
                .start_gtid(config.connection.server_id.get(), set)
                .await?;
            (String::new(), 4, None, None)
        }
        StartPoint::Binlog {
            file,
            offset,
            anchor,
        } => {
            connection
                .execute("SET @master_binlog_checksum='CRC32'")
                .await?;
            if start.finite {
                connection.start_binlog_history(file, *offset).await?;
            } else {
                connection
                    .start_binlog(config.connection.server_id.get(), file, *offset)
                    .await?;
            }
            (file.clone(), *offset, anchor.clone(), None)
        }
    };
    let mut decoder = Binlog::new(Start {
        source: start.source.clone(),
        stream: start.stream.clone(),
        config: config.clone(),
        tables: start.tables,
        binding: start.binding,
        file,
        offset,
        anchor,
        sequence: start.sequence.clone(),
        skipped: start.skipped,
    })?;
    if row_semantics {
        decoder = decoder.with_row_semantics();
    }
    if start.positional {
        decoder = decoder.with_positional_metadata();
    }
    if matches!(start.point, StartPoint::Gtid(_)) {
        decoder = decoder.with_gtid_start();
    }
    if let Some((format, confirmed)) = history {
        decoder.after_snapshot(format, confirmed);
        return Ok(decoder);
    }
    // A sent dump request is not evidence that the server accepted the cursor.
    for _ in 0..2 {
        let frame = read_event(connection).await?;
        anyhow::ensure!(
            decoder.decode(&frame)?.is_empty(),
            "MySQL data arrived before startup completed"
        );
        if decoder.ready() {
            return Ok(decoder);
        }
    }
    anyhow::bail!("MySQL did not provide its replication format during startup")
}

/// The binary log file and offset the configured `startFrom` names, for an
/// activation without a committed position.
async fn configured_start(
    connection: &mut Connection,
    config: &MySqlConfig,
) -> Result<(String, u32)> {
    Ok(match &config.start {
        MySqlStartPosition::Gtid { .. } => (String::new(), 4),
        MySqlStartPosition::Start => {
            let logs = connection.query("SHOW BINARY LOGS").await?;
            let first = logs
                .values
                .first()
                .context("MySQL binary log is unavailable")?;
            (field(first, 0)?.to_string(), 4)
        }
        MySqlStartPosition::Position { file, position } => (file.clone(), *position),
        MySqlStartPosition::End => {
            let statement = if connection.version >= (8, 4, 0) {
                "SHOW BINARY LOG STATUS"
            } else {
                "SHOW MASTER STATUS"
            };
            let rows = connection.query(statement).await?;
            let [row] = rows.values.as_slice() else {
                anyhow::bail!("MySQL binary log is unavailable");
            };
            (field(row, 0)?.to_string(), field(row, 1)?.parse()?)
        }
        MySqlStartPosition::Snapshot { .. } => {
            anyhow::bail!("MySQL snapshot has no committed boundary")
        }
    })
}
