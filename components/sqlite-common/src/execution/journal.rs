// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{SqliteConfig, SqliteReplayConfig};
use anyhow::{Context, Result};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use drasi_contracts::{
    ComponentId, InputPositionComparator, InputPositionPolicy, SourceFailure, SourceProgressKey,
    SourceProgressSnapshot, SourceProgressView, SourceTransaction, SourceTransactionCodec,
    SourceTransactionLimits, StreamId,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handover {
    pub version: u32,
    pub epoch: Uuid,
    pub binding: String,
    pub completed: bool,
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
    )?))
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
}

impl Journal {
    pub fn open(
        connection: &Connection,
        config: &SqliteConfig,
        source: ComponentId,
        stream: &StreamId,
        progress: (&SourceProgressView, &SourceProgressSnapshot),
        schema: String,
        bootstrap: Option<Uuid>,
    ) -> Result<Self> {
        let (owner, snapshot) = progress;
        let limits = config
            .replay
            .clone()
            .context("SQLite journal settings missing")?;
        let binding = binding(config, &source, stream, owner, bootstrap.is_some())?;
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
                "SQLite journal is missing for an existing consumer cursor"
            );
            let mut listing = transaction.prepare("SELECT name FROM pragma_table_list WHERE schema='main' AND type='table' AND lower(substr(name,1,7)) != 'sqlite_'")?;
            let mut rows = listing.query([])?;
            while let Some(row) = rows.next()? {
                let table: String = row.get(0)?;
                anyhow::ensure!(
                    !table.to_ascii_lowercase().starts_with("__drasi_"),
                    "unrecognized SQLite journal; explicit recovery required"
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
                    "SQLite replay cannot adopt existing rows without coordinated bootstrap"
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
            coordinated == bootstrap.is_some(),
            "SQLite coordinated journal requires its paired snapshot; initialization mode cannot change"
        );
        if let Some(expected) = bootstrap {
            let epoch: String = transaction.query_row(
                "SELECT epoch FROM __drasi_journal_bootstrap_v1 WHERE singleton=1",
                [],
                |row| row.get(0),
            )?;
            anyhow::ensure!(
                Uuid::parse_str(&epoch)? == expected,
                "SQLite bootstrap journal identity changed"
            );
        }
        let (stored, epoch, head, retired, bytes): (String, String, u64, u64, u64) = transaction.query_row(
            "SELECT binding,epoch,head,retired,bytes FROM __drasi_journal_state_v1 WHERE singleton=1", [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )?;
        anyhow::ensure!(
            stored == binding,
            "SQLite journal belongs to a different source, stream, consumer or table selection"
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
            bootstrap.is_none_or(|expected| expected == epoch),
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
        };
        let resume = journal.position(snapshot)?;
        anyhow::ensure!(
            resume >= retired && resume <= head,
            "SQLite consumer cursor is outside retained history"
        );
        journal.sent = resume;
        transaction.commit()?;
        Ok(journal)
    }

    pub fn position(&self, snapshot: &SourceProgressSnapshot) -> Result<u64> {
        anyhow::ensure!(
            snapshot.failure.is_none() && snapshot.reset_generation == self.generation,
            "SQLite consumer progress is fenced or reset"
        );
        let Some(position) = checkpoint(snapshot, &self.source, self.epoch)? else {
            anyhow::ensure!(
                self.retired == 0,
                "SQLite consumer has no cursor for already retired history"
            );
            return Ok(0);
        };
        Ok(position)
    }

    pub fn identity(&self, sequence: u64) -> Result<Bytes> {
        identity(self.epoch, sequence)
    }

    pub fn append(
        &self,
        connection: &Connection,
        payload: &[u8],
        timestamp: DateTime<Utc>,
    ) -> Result<(u64, u64)> {
        let head = self
            .head
            .checked_add(1)
            .filter(|head| *head <= i64::MAX as u64)
            .context("SQLite journal sequence exhausted")?;
        let bytes = self
            .bytes
            .checked_add(payload.len() as u64)
            .context("SQLite journal byte count overflow")?;
        anyhow::ensure!(
            head - self.retired <= self.limits.max_transactions.get() as u64
                && bytes <= self.limits.max_bytes.get() as u64,
            "SQLite journal is full; transaction was not committed"
        );
        connection.execute(
            "INSERT INTO __drasi_journal_outbox_v1 VALUES(?1,?2,?3)",
            params![head, timestamp.timestamp_millis(), payload],
        )?;
        anyhow::ensure!(connection.execute("UPDATE __drasi_journal_state_v1 SET head=?1,bytes=?2 WHERE singleton=1 AND head=?3 AND bytes=?4",
            params![head, bytes, self.head, self.bytes])? == 1, "SQLite journal head changed unexpectedly");
        Ok((head, bytes))
    }

    pub fn feedback(
        &mut self,
        connection: &Connection,
        snapshot: &SourceProgressSnapshot,
    ) -> Result<()> {
        let position = self.position(snapshot)?;
        anyhow::ensure!(
            position >= self.retired && position <= self.sent,
            "SQLite consumer progress moved outside emitted history"
        );
        if !snapshot.ready || position == self.retired {
            return Ok(());
        }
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

    pub fn next(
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
        let transaction = SourceTransactionCodec::decode_committed(&payload, limits)?;
        let identity = self.identity(sequence)?;
        anyhow::ensure!(
            transaction.source_id() == &self.source
                && transaction.transaction_id() == identity.as_ref()
                && transaction.position() == identity.as_ref(),
            "SQLite replay record identity is damaged"
        );
        let timestamp = DateTime::from_timestamp_millis(timestamp)
            .context("invalid SQLite journal timestamp")?;
        self.sent = sequence;
        Ok(Some((sequence, timestamp, transaction)))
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
