// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{SqliteConfig, SqliteReplayConfig};
use anyhow::{Context, Result};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use drasi_contracts::sync::MutexExt;
use drasi_contracts::{
    ComponentId, InputPositionComparator, InputPositionPolicy, SourceFailure, SourceProgressKey,
    SourceProgressSnapshot, SourceProgressView, SourceTransaction, SourceTransactionCodec,
    SourceTransactionLimits, StreamId,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

/// One subscriber's snapshot, kept in its bootstrap state: the journal it
/// was taken against and the journal position (`position`) it covers.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handover {
    pub version: u32,
    pub epoch: Uuid,
    pub binding: String,
    pub completed: bool,
    #[serde(default)]
    pub position: u64,
}

/// How a journal relates to coordinated snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coordination {
    /// The journal admits no coordinated snapshot.
    None,
    /// A coordinated snapshot. The first one creates the journal with this
    /// epoch; later ones adopt the existing journal at its head.
    Snapshot(Uuid),
    /// The coordinated live worker. Its journal is created by the first
    /// snapshot, and it starts at once from the port view's position or the
    /// oldest record still retained, whichever is later.
    Live,
}

impl Coordination {
    fn coordinated(self) -> bool {
        self != Self::None
    }
}

/// One retained journal record.
pub struct JournalRecord {
    pub sequence: u64,
    pub timestamp: DateTime<Utc>,
    pub transaction: SourceTransaction,
}

/// The most records one catch-up page reads.
pub const PAGE_RECORDS: usize = 32;

/// The running journal's epoch and retired position, published by its
/// worker so a returning subscriber can be told whether the journal can
/// still be re-read from its position without waiting for the worker.
#[derive(Default)]
pub struct JournalBounds(std::sync::Mutex<Option<(Uuid, u64)>>);

impl JournalBounds {
    fn set(&self, epoch: Uuid, retired: u64) {
        *self.0.lock_recover() = Some((epoch, retired));
    }

    pub(super) fn clear(&self) {
        *self.0.lock_recover() = None;
    }

    /// Whether every record after `position` (a journal position) is still
    /// retained, so the journal can be re-read from there; `None` while no
    /// worker runs the journal.
    pub fn retains(&self, position: &[u8]) -> Result<Option<bool>> {
        let (epoch, sequence) = position_of(position)?;
        let bounds = *self.0.lock_recover();
        Ok(bounds.map(|(current, retired)| epoch == current && sequence >= retired))
    }
}

/// Whether the journal in the file at `path` still retains every record
/// after `position`, read directly while no worker owns the file. `None`
/// while the file cannot be read (a starting worker holds its exclusive
/// lock). A missing file or one without a journal retains nothing.
pub fn file_retains(path: &std::path::Path, position: &[u8]) -> Result<Option<bool>> {
    let (epoch, sequence) = position_of(position)?;
    if !path.exists() {
        return Ok(Some(false));
    }
    let read = || -> rusqlite::Result<Option<(String, u64)>> {
        let connection = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        // Never wait on a starting worker's exclusive lock: the caller polls
        // the bounds it publishes between attempts.
        connection.busy_timeout(std::time::Duration::ZERO)?;
        let journal: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='__drasi_journal_state_v1')",
            [],
            |row| row.get(0),
        )?;
        if !journal {
            return Ok(None);
        }
        connection
            .query_row(
                "SELECT epoch,retired FROM __drasi_journal_state_v1 WHERE singleton=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
    };
    Ok(match read() {
        Ok(None) => Some(false),
        Ok(Some((current, retired))) => {
            Some(Uuid::parse_str(&current)? == epoch && sequence >= retired)
        }
        Err(_) => None,
    })
}

/// The journal after one appended record, applied once the write commits.
pub struct Appended {
    pub head: u64,
    pub bytes: u64,
    pub retired: u64,
}

/// The journal epoch and the retained range `(retired, head]` recorded in a
/// coordinated journal file, read by a direct connection while no live worker
/// owns the file. `None` when the file has no coordinated journal.
pub fn retained(connection: &Connection) -> Result<Option<(Uuid, u64, u64)>> {
    let coordinated: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='__drasi_journal_bootstrap_v1')",
        [],
        |row| row.get(0),
    )?;
    if !coordinated {
        return Ok(None);
    }
    let (epoch, retired, head): (String, u64, u64) = connection.query_row(
        "SELECT epoch,retired,head FROM __drasi_journal_state_v1 WHERE singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(Some((Uuid::parse_str(&epoch)?, retired, head)))
}

/// Up to [`PAGE_RECORDS`] retained records after `after`, up to and
/// including `through`, in journal order. A record the reader needs that is
/// no longer retained is an error.
pub fn page(
    connection: &Connection,
    source: &ComponentId,
    epoch: Uuid,
    after: u64,
    through: u64,
    limits: SourceTransactionLimits,
) -> Result<Vec<JournalRecord>> {
    let mut statement = connection.prepare(
        "SELECT sequence,timestamp,payload FROM __drasi_journal_outbox_v1 WHERE sequence>?1 AND sequence<=?2 ORDER BY sequence LIMIT ?3",
    )?;
    let rows = statement
        .query_map(params![after, through, PAGE_RECORDS as u64], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<(u64, i64, Vec<u8>)>>>()?;
    let mut expected = after;
    let mut records = Vec::with_capacity(rows.len());
    for (sequence, timestamp, payload) in rows {
        expected += 1;
        anyhow::ensure!(
            sequence == expected,
            SourceFailure::PositionUnavailable(format!(
                "SQLite journal no longer retains record {expected}"
            ))
        );
        records.push(record(
            source, epoch, sequence, timestamp, &payload, limits,
        )?);
    }
    anyhow::ensure!(
        !records.is_empty() || after >= through,
        SourceFailure::PositionUnavailable(format!(
            "SQLite journal no longer retains record {}",
            after + 1
        ))
    );
    Ok(records)
}

fn record(
    source: &ComponentId,
    epoch: Uuid,
    sequence: u64,
    timestamp: i64,
    payload: &[u8],
    limits: SourceTransactionLimits,
) -> Result<JournalRecord> {
    let transaction = SourceTransactionCodec::decode_committed(payload, limits)?;
    let identity = identity(epoch, sequence)?;
    anyhow::ensure!(
        transaction.source_id() == source
            && transaction.transaction_id() == identity.as_ref()
            && transaction.position() == identity.as_ref(),
        "SQLite replay record identity is damaged"
    );
    Ok(JournalRecord {
        sequence,
        timestamp: DateTime::from_timestamp_millis(timestamp)
            .context("invalid SQLite journal timestamp")?,
        transaction,
    })
}

/// The journal position `(epoch, sequence)` of a subscriber's saved
/// checkpoint for the source.
pub fn position_of(position: &[u8]) -> Result<(Uuid, u64)> {
    let position: Position = serde_json::from_slice(position)?;
    anyhow::ensure!(
        position.version == 1,
        SourceFailure::PositionUnavailable(format!(
            "SQLite cursor has an unknown version {}",
            position.version
        ))
    );
    Ok((position.epoch, position.sequence))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Position {
    version: u32,
    epoch: Uuid,
    sequence: u64,
}

pub fn identity(epoch: Uuid, sequence: u64) -> Result<Bytes> {
    Ok(Bytes::from(serde_json::to_vec(&Position {
        version: 1,
        epoch,
        sequence,
    })?))
}

pub fn binding(
    config: &SqliteConfig,
    source: &ComponentId,
    stream: &StreamId,
    owner: &SourceProgressView,
    coordinated: bool,
) -> Result<String> {
    let mut tables = config.tables.clone();
    tables.sort();
    let mut binding = serde_json::to_string(&(
        1u32,
        source.as_str(),
        stream.as_str(),
        owner.graph_id(),
        owner.component_id().as_str(),
        tables,
    ))?;
    if !config.table_keys.is_empty() {
        let mut keys = config.table_keys.clone();
        keys.sort_by(|left, right| left.table.cmp(&right.table));
        binding = serde_json::to_string(&("keys-v1", binding, keys))?;
    }
    Ok(if coordinated {
        serde_json::to_string(&("coordinated-v1", binding))?
    } else {
        binding
    })
}

struct CursorOrder;
impl InputPositionComparator for CursorOrder {
    fn is_after(&self, event: &[u8], handled: &[u8]) -> Result<bool> {
        let event: Position = serde_json::from_slice(event)?;
        let handled: Position = serde_json::from_slice(handled)?;
        anyhow::ensure!(
            event.version == 1 && handled.version == 1 && event.epoch == handled.epoch,
            "SQLite cursor comparison requires the same journal identity"
        );
        Ok(event.sequence > handled.sequence)
    }
}

pub fn position_policy(source: &ComponentId) -> Result<Arc<InputPositionPolicy>> {
    Ok(Arc::new(InputPositionPolicy::new(
        SourceProgressKey::Source(source.clone()),
        Arc::new(CursorOrder),
    )))
}

pub fn checkpoint(
    snapshot: &SourceProgressSnapshot,
    source: &ComponentId,
    epoch: Uuid,
) -> Result<Option<u64>> {
    let Some(checkpoint) = snapshot
        .checkpoints
        .get(&SourceProgressKey::Source(source.clone()))
    else {
        return Ok(None);
    };
    let position: Position = serde_json::from_slice(
        checkpoint
            .source_position
            .as_deref()
            .context("SQLite cursor has no position")?,
    )?;
    anyhow::ensure!(
        position.version == 1
            && position.epoch == epoch
            && position.sequence == checkpoint.sequence,
        "SQLite cursor identity does not match the retained journal"
    );
    Ok(Some(position.sequence))
}

pub(super) struct Journal {
    pub source: ComponentId,
    pub epoch: Uuid,
    pub head: u64,
    pub retired: u64,
    pub bytes: u64,
    pub sent: u64,
    pub schema: String,
    generation: u64,
    limits: SqliteReplayConfig,
    /// The journal may release history while every subscriber is stopped:
    /// each returning subscriber then catches up or resets on its own.
    releases: bool,
    /// The port view says no running subscriber holds the history.
    unheld: bool,
    /// The oldest record a catch-up still reads.
    floor: Option<u64>,
    /// The re-reads the port view asked for so far.
    rereads: u64,
    bounds: Option<Arc<JournalBounds>>,
}

impl Journal {
    pub(super) fn open(
        connection: &Connection,
        config: &SqliteConfig,
        source: ComponentId,
        stream: &StreamId,
        progress: (&SourceProgressView, &SourceProgressSnapshot),
        schema: String,
        coordination: Coordination,
    ) -> Result<Self> {
        let (owner, snapshot) = progress;
        let limits = config
            .replay
            .clone()
            .context("SQLite journal settings missing")?;
        let binding = binding(config, &source, stream, owner, coordination.coordinated())?;
        let existing: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='__drasi_journal_state_v1')",
            [],
            |row| row.get(0),
        )?;
        let transaction = connection.unchecked_transaction()?;
        if !existing {
            anyhow::ensure!(
                !snapshot
                    .checkpoints
                    .contains_key(&SourceProgressKey::Source(source.clone())),
                SourceFailure::PositionUnavailable(
                    "SQLite journal is missing for an existing subscriber cursor".into()
                )
            );
            anyhow::ensure!(
                coordination != Coordination::Live,
                SourceFailure::Unsupported(
                    "SQLite coordinated journal requires its paired snapshot; initialization mode cannot change".into()
                )
            );
            let bootstrap = match coordination {
                Coordination::Snapshot(epoch) => Some(epoch),
                Coordination::None | Coordination::Live => None,
            };
            let mut listing = transaction.prepare("SELECT name FROM pragma_table_list WHERE schema='main' AND type='table' AND lower(substr(name,1,7)) != 'sqlite_'")?;
            let mut rows = listing.query([])?;
            while let Some(row) = rows.next()? {
                let table: String = row.get(0)?;
                anyhow::ensure!(
                    !table.to_ascii_lowercase().starts_with("__drasi_"),
                    SourceFailure::Unsupported(format!(
                        "unrecognized SQLite journal table '{table}'; explicit recovery required"
                    ))
                );
                if !config.tables.is_empty() && !config.tables.contains(&table) {
                    continue;
                }
                let populated: bool = transaction.query_row(
                    &format!(
                        "SELECT EXISTS(SELECT 1 FROM \"{}\")",
                        table.replace('"', "\"\"")
                    ),
                    [],
                    |row| row.get(0),
                )?;
                anyhow::ensure!(
                    !populated || bootstrap.is_some(),
                    SourceFailure::Unsupported(format!(
                        "SQLite replay cannot adopt the existing rows of '{table}' without coordinated bootstrap"
                    ))
                );
            }
            drop(rows);
            drop(listing);
            transaction.execute_batch(
                "CREATE TABLE __drasi_journal_state_v1(
                   singleton INTEGER PRIMARY KEY CHECK(singleton=1), binding TEXT NOT NULL,
                   epoch TEXT NOT NULL, head INTEGER NOT NULL, retired INTEGER NOT NULL, bytes INTEGER NOT NULL,
                   source_schema TEXT NOT NULL);
                 CREATE TABLE __drasi_journal_outbox_v1(
                   sequence INTEGER PRIMARY KEY, timestamp INTEGER NOT NULL, payload BLOB NOT NULL);"
            )?;
            transaction.execute(
                "INSERT INTO __drasi_journal_state_v1 VALUES(1,?1,?2,0,0,0,?3)",
                params![
                    binding,
                    bootstrap.unwrap_or_else(Uuid::new_v4).to_string(),
                    schema
                ],
            )?;
            if let Some(epoch) = bootstrap {
                transaction.execute_batch("CREATE TABLE __drasi_journal_bootstrap_v1(singleton INTEGER PRIMARY KEY CHECK(singleton=1), epoch TEXT NOT NULL)")?;
                transaction.execute(
                    "INSERT INTO __drasi_journal_bootstrap_v1 VALUES(1,?1)",
                    [epoch.to_string()],
                )?;
            }
        }
        let coordinated: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='__drasi_journal_bootstrap_v1')",
            [],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            coordinated == coordination.coordinated(),
            SourceFailure::SchemaChanged(
                "SQLite coordinated journal requires its paired snapshot; initialization mode cannot change".into()
            )
        );
        let marker = if coordinated {
            let epoch: String = transaction.query_row(
                "SELECT epoch FROM __drasi_journal_bootstrap_v1 WHERE singleton=1",
                [],
                |row| row.get(0),
            )?;
            Some(Uuid::parse_str(&epoch)?)
        } else {
            None
        };
        let (stored, epoch, head, retired, bytes): (String, String, u64, u64, u64) = transaction.query_row(
            "SELECT binding,epoch,head,retired,bytes FROM __drasi_journal_state_v1 WHERE singleton=1", [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )?;
        anyhow::ensure!(
            stored == binding,
            SourceFailure::SchemaChanged(
                "SQLite journal belongs to a different source, stream, subscriber or table selection"
                    .into()
            )
        );
        // DDL applied while the source was stopped may only extend the
        // capture identity the journal's element IDs are bound to.
        let recorded_schema: String = transaction.query_row(
            "SELECT source_schema FROM __drasi_journal_state_v1 WHERE singleton=1",
            [],
            |row| row.get(0),
        )?;
        if schema != recorded_schema {
            super::identity::CaptureIdentity::decode(&schema)?
                .check_extends(&super::identity::CaptureIdentity::decode(&recorded_schema)?)?;
            transaction.execute(
                "UPDATE __drasi_journal_state_v1 SET source_schema=?1 WHERE singleton=1",
                [&schema],
            )?;
        }
        anyhow::ensure!(retired <= head, "SQLite journal progress is damaged");
        let (count, total, low, high): (u64, u64, Option<u64>, Option<u64>) = transaction.query_row(
            "SELECT count(*),coalesce(sum(length(payload)),0),min(sequence),max(sequence) FROM __drasi_journal_outbox_v1", [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        anyhow::ensure!(
            count == head - retired
                && total == bytes
                && (count == 0 || (low == Some(retired + 1) && high == Some(head))),
            "SQLite journal has missing or damaged records"
        );
        anyhow::ensure!(
            count <= limits.max_transactions.get() as u64 && bytes <= limits.max_bytes.get() as u64,
            "SQLite retained journal exceeds configured limits"
        );
        let epoch = Uuid::parse_str(&epoch)?;
        anyhow::ensure!(
            marker.is_none_or(|marker| marker == epoch),
            "SQLite bootstrap and journal identities disagree"
        );
        let mut journal = Self {
            source,
            epoch,
            head,
            retired,
            bytes,
            sent: head,
            generation: snapshot.reset_generation,
            limits,
            schema,
            releases: true,
            unheld: false,
            floor: None,
            rereads: snapshot.reread_generation,
            bounds: None,
        };
        let resume = match (journal.position(snapshot)?, coordination) {
            (Some(position), _) if position > head => {
                return Err(SourceFailure::PositionUnavailable(format!(
                    "SQLite subscriber cursor {position} is past the journal head {head}"
                ))
                .into())
            }
            // Each subscriber catches up (coordinated) or is re-read, or
            // resets, on its own: one whose position is no longer retained
            // never stops the source or its siblings.
            (Some(position), _) => position.max(retired),
            (None, Coordination::Live | Coordination::Snapshot(_)) => retired,
            // Without a snapshot, a source with no subscriber position would
            // silently skip the history it already retired.
            (None, Coordination::None) => {
                anyhow::ensure!(
                    retired == 0,
                    SourceFailure::PositionUnavailable(
                        "SQLite subscriber has no cursor for already retired history".into()
                    )
                );
                0
            }
        };
        journal.sent = resume;
        transaction.commit()?;
        Ok(journal)
    }

    /// The port view's confirmed position in this journal, if it has one.
    pub(super) fn position(&self, snapshot: &SourceProgressSnapshot) -> Result<Option<u64>> {
        anyhow::ensure!(
            snapshot.failure.is_none() && snapshot.reset_generation == self.generation,
            "SQLite subscriber progress is fenced or reset"
        );
        checkpoint(snapshot, &self.source, self.epoch)
    }

    pub(super) fn identity(&self, sequence: u64) -> Result<Bytes> {
        identity(self.epoch, sequence)
    }

    /// Appends one record in the caller's write transaction. A full journal
    /// fails the write while a running subscriber holds its history; while
    /// every subscriber is stopped it retires its oldest records instead.
    /// Returns the new head, byte count and retired position, which the
    /// caller applies once the write committed.
    pub(super) fn append(
        &self,
        connection: &Connection,
        payload: &[u8],
        timestamp: DateTime<Utc>,
    ) -> Result<Appended> {
        let head = self
            .head
            .checked_add(1)
            .filter(|head| *head <= i64::MAX as u64)
            .context("SQLite journal sequence exhausted")?;
        let mut bytes = self
            .bytes
            .checked_add(payload.len() as u64)
            .context("SQLite journal byte count overflow")?;
        let mut retired = self.retired;
        let mut prior = self.bytes;
        let max_transactions = self.limits.max_transactions.get() as u64;
        let max_bytes = self.limits.max_bytes.get() as u64;
        if head - retired > max_transactions || bytes > max_bytes {
            if let Some((through, removed)) = self.releasable(
                connection,
                (head - retired).saturating_sub(max_transactions),
                bytes.saturating_sub(max_bytes),
            )? {
                bytes -= removed;
                prior -= removed;
                self.release_in(connection, through, removed)?;
                retired = through;
            }
        }
        anyhow::ensure!(
            head - retired <= max_transactions && bytes <= max_bytes,
            "SQLite journal is full; transaction was not committed"
        );
        connection.execute(
            "INSERT INTO __drasi_journal_outbox_v1 VALUES(?1,?2,?3)",
            params![head, timestamp.timestamp_millis(), payload],
        )?;
        anyhow::ensure!(connection.execute("UPDATE __drasi_journal_state_v1 SET head=?1,bytes=?2 WHERE singleton=1 AND head=?3 AND bytes=?4",
            params![head, bytes, self.head, prior])? == 1, "SQLite journal head changed unexpectedly");
        Ok(Appended {
            head,
            bytes,
            retired,
        })
    }

    /// While every subscriber is stopped, the oldest records whose release
    /// frees at least `count` records and `bytes` bytes: through which
    /// sequence, and how many bytes they hold. Only records the live replay
    /// has sent and no catch-up reads are released. `None` when nothing may
    /// be released or not enough.
    fn releasable(
        &self,
        connection: &Connection,
        count: u64,
        bytes: u64,
    ) -> Result<Option<(u64, u64)>> {
        if !self.releases || !self.unheld || (count == 0 && bytes == 0) {
            return Ok(None);
        }
        let cap = self.sent.min(self.floor.unwrap_or(u64::MAX));
        let mut statement = connection.prepare(
            "SELECT sequence,length(payload) FROM __drasi_journal_outbox_v1 \
             WHERE sequence>?1 AND sequence<=?2 ORDER BY sequence",
        )?;
        let mut rows = statement.query(params![self.retired, cap])?;
        let (mut released, mut freed) = (0u64, 0u64);
        while let Some(row) = rows.next()? {
            let (sequence, length): (u64, u64) = (row.get(0)?, row.get(1)?);
            released += 1;
            freed += length;
            if released >= count && freed >= bytes {
                return Ok(Some((sequence, freed)));
            }
        }
        Ok(None)
    }

    /// Retire every record through `through`, which hold `removed` bytes, in
    /// the caller's transaction, and record the loss.
    fn release_in(&self, connection: &Connection, through: u64, removed: u64) -> Result<()> {
        let deleted = connection.execute(
            "DELETE FROM __drasi_journal_outbox_v1 WHERE sequence<=?1",
            [through],
        )?;
        anyhow::ensure!(
            deleted as u64 == through - self.retired,
            "SQLite retirement has missing records"
        );
        let bytes = self
            .bytes
            .checked_sub(removed)
            .context("SQLite journal byte accounting damaged")?;
        anyhow::ensure!(connection.execute("UPDATE __drasi_journal_state_v1 SET retired=?1,bytes=?2 WHERE singleton=1 AND retired=?3 AND bytes=?4",
            params![through, bytes, self.retired, self.bytes])? == 1, "SQLite retirement changed unexpectedly");
        log::warn!(
            "SQLite: every subscriber is stopped and the journal reached its limit; \
             released transactions {} through {}. A subscriber that returns behind them takes a \
             new snapshot or fails",
            self.retired + 1,
            through
        );
        Ok(())
    }

    /// Retire what the port view confirmed, but never a record the live
    /// replay has not sent yet or one a catch-up still reads (`floor`). A
    /// view behind the retired records changes nothing: its subscribers
    /// catch up or reset on their own.
    ///
    /// While every subscriber is stopped, the journal also keeps at most
    /// `stopped_history_limit_bytes` (or `max_bytes`) and retires its oldest
    /// records beyond it.
    ///
    /// When the port view asks for a re-read (`reread_generation`), the live
    /// replay moves back to the view's confirmed position, which the view
    /// pinned for a returning subscriber; returns whether it moved. Every
    /// subscriber's pipe drops what it already received.
    pub(super) fn feedback(
        &mut self,
        connection: &Connection,
        snapshot: &SourceProgressSnapshot,
        floor: Option<u64>,
    ) -> Result<bool> {
        let confirmed = self.position(snapshot)?;
        self.unheld = snapshot.ready && snapshot.history_unheld;
        self.floor = floor;
        let mut rewound = false;
        if snapshot.reread_generation > self.rereads {
            self.rereads = snapshot.reread_generation;
            if let Some(position) = confirmed.filter(|position| *position < self.sent) {
                anyhow::ensure!(
                    position >= self.retired,
                    SourceFailure::PositionUnavailable(format!(
                        "SQLite journal no longer retains the records after {position}"
                    ))
                );
                log::info!("SQLite source re-reads its journal after {position}");
                self.sent = position;
                rewound = true;
            }
        }
        if let Some(confirmed) = confirmed {
            anyhow::ensure!(
                confirmed <= self.head,
                "SQLite subscriber progress moved outside emitted history"
            );
            let position = confirmed.min(self.sent).min(floor.unwrap_or(u64::MAX));
            if snapshot.ready && position > self.retired {
                self.retire(connection, position)?;
            }
        }
        let limit = self
            .limits
            .stopped_history_limit_bytes
            .unwrap_or(self.limits.max_bytes.get() as u64);
        if self.bytes > limit {
            let release = match self.releasable(connection, 0, self.bytes - limit)? {
                Some(release) => Some(release),
                None => self.releasable_all(connection)?,
            };
            if let Some((through, removed)) = release {
                let transaction = connection.unchecked_transaction()?;
                self.release_in(&transaction, through, removed)?;
                transaction.commit()?;
                self.retired = through;
                self.bytes -= removed;
            }
        }
        self.publish_bounds();
        Ok(rewound)
    }

    /// Publishes this journal's bounds to `bounds` from now on.
    pub(super) fn bind_bounds(&mut self, bounds: Arc<JournalBounds>) {
        self.bounds = Some(bounds);
        self.publish_bounds();
    }

    /// Publishes the epoch and retired position after they may have moved.
    pub(super) fn publish_bounds(&self) {
        if let Some(bounds) = &self.bounds {
            bounds.set(self.epoch, self.retired);
        }
    }

    /// Every record that may be released now, when not enough can be to
    /// reach the limit.
    fn releasable_all(&self, connection: &Connection) -> Result<Option<(u64, u64)>> {
        if !self.releases || !self.unheld {
            return Ok(None);
        }
        let cap = self.sent.min(self.floor.unwrap_or(u64::MAX));
        if cap <= self.retired {
            return Ok(None);
        }
        let removed: u64 = connection.query_row(
            "SELECT coalesce(sum(length(payload)),0) FROM __drasi_journal_outbox_v1 WHERE sequence>?1 AND sequence<=?2",
            params![self.retired, cap],
            |row| row.get(0),
        )?;
        Ok(Some((cap, removed)))
    }

    /// Retire every record through `position`, which every subscriber that
    /// holds the history has handled.
    fn retire(&mut self, connection: &Connection, position: u64) -> Result<()> {
        let transaction = connection.unchecked_transaction()?;
        let removed: u64 = transaction.query_row(
            "SELECT coalesce(sum(length(payload)),0) FROM __drasi_journal_outbox_v1 WHERE sequence<=?1", [position], |row| row.get(0),
        )?;
        let bytes = self
            .bytes
            .checked_sub(removed)
            .context("SQLite journal byte accounting damaged")?;
        let deleted = transaction.execute(
            "DELETE FROM __drasi_journal_outbox_v1 WHERE sequence<=?1",
            [position],
        )?;
        anyhow::ensure!(
            deleted as u64 == position - self.retired,
            "SQLite retirement has missing records"
        );
        anyhow::ensure!(transaction.execute("UPDATE __drasi_journal_state_v1 SET retired=?1,bytes=?2 WHERE singleton=1 AND retired=?3 AND bytes=?4",
            params![position, bytes, self.retired, self.bytes])? == 1, "SQLite retirement changed unexpectedly");
        transaction.commit()?;
        self.retired = position;
        self.bytes = bytes;
        Ok(())
    }

    pub(super) fn next(
        &mut self,
        connection: &Connection,
        limits: SourceTransactionLimits,
    ) -> Result<Option<(u64, DateTime<Utc>, SourceTransaction)>> {
        let row: Option<(u64, i64, Vec<u8>)> = connection.query_row(
            "SELECT sequence,timestamp,payload FROM __drasi_journal_outbox_v1 WHERE sequence>?1 ORDER BY sequence LIMIT 1",
            [self.sent], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?;
        let Some((sequence, timestamp, payload)) = row else {
            anyhow::ensure!(self.sent == self.head, "SQLite replay record is missing");
            return Ok(None);
        };
        anyhow::ensure!(
            sequence == self.sent + 1,
            "SQLite replay sequence has a gap"
        );
        let record = record(
            &self.source,
            self.epoch,
            sequence,
            timestamp,
            &payload,
            limits,
        )?;
        self.sent = sequence;
        Ok(Some((sequence, record.timestamp, record.transaction)))
    }

    /// Up to [`PAGE_RECORDS`] retained records after `after`, through
    /// `through`, for a subscriber catching up. The live replay is untouched.
    pub(super) fn page(
        &self,
        connection: &Connection,
        after: u64,
        through: u64,
        limits: SourceTransactionLimits,
    ) -> Result<Vec<JournalRecord>> {
        anyhow::ensure!(
            after >= self.retired && through <= self.head,
            SourceFailure::PositionUnavailable(format!(
                "SQLite journal no longer retains records {after}..{through}"
            ))
        );
        page(connection, &self.source, self.epoch, after, through, limits)
    }
}

/// The three journal tables a persistent SQLite source owns.
pub const OWNED_TABLES: [&str; 3] = [
    "__drasi_journal_outbox_v1",
    "__drasi_journal_bootstrap_v1",
    "__drasi_journal_state_v1",
];

/// The source identifier recorded in a stored journal binding, if any.
fn binding_source(binding: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(binding).ok()?;
    let items = value.as_array()?;
    match items.first()? {
        serde_json::Value::String(tag) if tag == "coordinated-v1" || tag == "keys-v1" => {
            binding_source(items.get(1)?.as_str()?)
        }
        serde_json::Value::Number(version) if version.as_u64() == Some(1) => {
            Some(items.get(1)?.as_str()?.to_owned())
        }
        _ => None,
    }
}

/// The source the journal in the database file at `path` belongs to, if
/// the file has a journal: what orphan pruning lists, reached with a live
/// source's settings. Read only; a missing file has none.
pub fn journal_owner(
    path: &std::path::Path,
    busy_timeout: std::time::Duration,
) -> Result<Option<String>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let connection = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .context("SQLite inventory could not open the database file")?;
    connection.busy_timeout(busy_timeout)?;
    let state: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='__drasi_journal_state_v1')",
        [],
        |row| row.get(0),
    )?;
    if !state {
        return Ok(None);
    }
    let binding: Option<String> = connection
        .query_row(
            "SELECT binding FROM __drasi_journal_state_v1 WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(binding.as_deref().and_then(binding_source))
}

/// What [`erase_owned`] removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Erased {
    /// The journal tables of this source were dropped.
    Dropped,
    /// Nothing to remove: no database file or no journal.
    Absent,
    /// The journal belongs to another source; it was left untouched.
    NotOwned,
}

/// Drops this source's journal tables (`__drasi_journal_{outbox,bootstrap,
/// state}_v1`) in one transaction, never user tables.
///
/// Idempotent: a missing file or journal is success. Retry-safe: the tables
/// are dropped together or not at all, so a locked database (`SQLITE_BUSY`
/// after `busy_timeout`) leaves everything in place for a retry. A journal
/// whose binding names another source is left untouched.
pub fn erase_owned(
    path: &std::path::Path,
    source: &ComponentId,
    busy_timeout: std::time::Duration,
) -> Result<Erased> {
    if !path.try_exists()? {
        return Ok(Erased::Absent);
    }
    let connection = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .context("SQLite erase could not open the database file")?;
    connection.busy_timeout(busy_timeout)?;
    let transaction =
        rusqlite::Transaction::new_unchecked(&connection, rusqlite::TransactionBehavior::Immediate)
            .context("SQLite erase could not lock the database; retry")?;
    let state: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='__drasi_journal_state_v1')",
        [],
        |row| row.get(0),
    )?;
    if !state {
        return Ok(Erased::Absent);
    }
    let binding: Option<String> = transaction
        .query_row(
            "SELECT binding FROM __drasi_journal_state_v1 WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if binding.as_deref().and_then(binding_source).as_deref() != Some(source.as_str()) {
        return Ok(Erased::NotOwned);
    }
    for table in OWNED_TABLES {
        transaction.execute_batch(&format!("DROP TABLE IF EXISTS \"{table}\""))?;
    }
    transaction
        .commit()
        .context("SQLite erase could not commit; retry")?;
    Ok(Erased::Dropped)
}

#[cfg(test)]
mod erase_tests {
    use super::*;

    const SOURCE: &str = "00000000-0000-0000-0000-00000000004d";

    fn journal(path: &std::path::Path, source: &str) -> Result<()> {
        let connection = Connection::open(path)?;
        let binding = serde_json::to_string(&(
            "coordinated-v1",
            serde_json::to_string(&(1u32, source, "out", "graph", "query", Vec::<String>::new()))?,
        ))?;
        connection.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY);
             CREATE TABLE __drasi_journal_state_v1(singleton INTEGER PRIMARY KEY, binding TEXT NOT NULL);
             CREATE TABLE __drasi_journal_outbox_v1(sequence INTEGER PRIMARY KEY);
             CREATE TABLE __drasi_journal_bootstrap_v1(singleton INTEGER PRIMARY KEY);",
        )?;
        connection.execute(
            "INSERT INTO __drasi_journal_state_v1 VALUES(1,?1)",
            [binding],
        )?;
        Ok(())
    }

    fn tables(path: &std::path::Path) -> Result<Vec<String>> {
        let connection = Connection::open(path)?;
        let mut statement = connection
            .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")?;
        let names = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(names)
    }

    /// A file a starting worker holds exclusively is reported unreadable at
    /// once, so a re-read check keeps polling the bounds the worker is about
    /// to publish instead of spending its deadline waiting on the lock.
    #[test]
    fn a_locked_file_is_unreadable_at_once() -> Result<()> {
        let directory = std::env::temp_dir().join(format!("drasi-retains-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory)?;
        let path = directory.join("locked.db");
        let epoch = Uuid::new_v4();
        Connection::open(&path)?.execute_batch(&format!(
            "CREATE TABLE __drasi_journal_state_v1(singleton INTEGER PRIMARY KEY, epoch TEXT NOT NULL, retired INTEGER NOT NULL);
             INSERT INTO __drasi_journal_state_v1 VALUES(1,'{epoch}',3);"
        ))?;
        let position = identity(epoch, 5)?;
        let worker = Connection::open(&path)?;
        worker.execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;")?;
        let started = std::time::Instant::now();
        assert_eq!(file_retains(&path, &position)?, None);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "a locked file was waited on for {:?}",
            started.elapsed()
        );
        drop(worker);
        assert_eq!(file_retains(&path, &position)?, Some(true));
        std::fs::remove_dir_all(&directory)?;
        Ok(())
    }

    #[test]
    fn the_journal_owner_is_read_from_its_binding() -> Result<()> {
        let directory = std::env::temp_dir().join(format!("drasi-owner-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory)?;
        let path = directory.join("owned.db");
        let timeout = std::time::Duration::from_secs(1);
        assert_eq!(journal_owner(&path, timeout)?, None, "no file");
        Connection::open(&path)?.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY);")?;
        assert_eq!(journal_owner(&path, timeout)?, None, "no journal");
        std::fs::remove_file(&path)?;
        journal(&path, SOURCE)?;
        assert_eq!(journal_owner(&path, timeout)?.as_deref(), Some(SOURCE));
        let source = ComponentId::try_new(SOURCE)?;
        assert_eq!(erase_owned(&path, &source, timeout)?, Erased::Dropped);
        assert_eq!(journal_owner(&path, timeout)?, None);
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn erase_drops_only_owned_journal_tables_and_is_idempotent() -> Result<()> {
        let directory = std::env::temp_dir().join(format!("drasi-erase-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory)?;
        let path = directory.join("app.db");
        let source = ComponentId::try_new(SOURCE)?;
        let timeout = std::time::Duration::from_secs(1);
        assert_eq!(erase_owned(&path, &source, timeout)?, Erased::Absent);
        assert!(!path.exists(), "erase must not create a database file");
        journal(&path, SOURCE)?;
        assert_eq!(erase_owned(&path, &source, timeout)?, Erased::Dropped);
        assert_eq!(tables(&path)?, ["items"]);
        assert_eq!(erase_owned(&path, &source, timeout)?, Erased::Absent);

        let other = directory.join("other.db");
        journal(&other, "00000000-0000-0000-0000-000000000099")?;
        assert_eq!(erase_owned(&other, &source, timeout)?, Erased::NotOwned);
        assert_eq!(tables(&other)?.len(), 4);

        let locked = directory.join("locked.db");
        journal(&locked, SOURCE)?;
        let holder = Connection::open(&locked)?;
        holder.execute_batch("BEGIN EXCLUSIVE")?;
        assert!(erase_owned(&locked, &source, std::time::Duration::from_millis(50)).is_err());
        holder.execute_batch("ROLLBACK")?;
        drop(holder);
        assert_eq!(tables(&locked)?.len(), 4, "a locked erase changes nothing");
        assert_eq!(erase_owned(&locked, &source, timeout)?, Erased::Dropped);
        std::fs::remove_dir_all(&directory)?;
        Ok(())
    }

    #[test]
    fn a_record_no_longer_retained_is_an_unavailable_position() -> Result<()> {
        let connection = Connection::open_in_memory()?;
        connection.execute_batch(
            "CREATE TABLE __drasi_journal_outbox_v1(
               sequence INTEGER PRIMARY KEY, timestamp INTEGER NOT NULL, payload BLOB NOT NULL);",
        )?;
        const LIMIT: std::num::NonZeroUsize = std::num::NonZeroUsize::new(1024).expect("positive");
        let limits = SourceTransactionLimits {
            max_changes: LIMIT,
            max_bytes: LIMIT,
            max_duration_ms: std::num::NonZeroU64::new(1000).expect("positive"),
        };
        let Err(error) = page(
            &connection,
            &ComponentId::try_new(SOURCE)?,
            Uuid::new_v4(),
            0,
            2,
            limits,
        ) else {
            panic!("record 1 was never retained");
        };
        assert!(matches!(
            error.downcast_ref::<SourceFailure>(),
            Some(SourceFailure::PositionUnavailable(_))
        ));
        Ok(())
    }

    #[test]
    fn binding_source_reads_every_binding_shape() {
        let inner = serde_json::to_string(&(1u32, SOURCE, "out", "g", "q", Vec::<String>::new()))
            .expect("binding");
        assert_eq!(binding_source(&inner).as_deref(), Some(SOURCE));
        let keyed =
            serde_json::to_string(&("keys-v1", &inner, Vec::<String>::new())).expect("keys");
        assert_eq!(binding_source(&keyed).as_deref(), Some(SOURCE));
        let coordinated = serde_json::to_string(&("coordinated-v1", &keyed)).expect("coordinated");
        assert_eq!(binding_source(&coordinated).as_deref(), Some(SOURCE));
        assert_eq!(binding_source("not json"), None);
    }
}
