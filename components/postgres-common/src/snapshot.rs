// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Cursor reads of PostgreSQL snapshots, shared by the source's coordinated
//! snapshot and the standalone bootstrap provider.
//!
//! The caller opens the snapshot transaction (for example `BEGIN ISOLATION
//! LEVEL REPEATABLE READ READ ONLY`, with an imported snapshot) and lists the
//! tables to read. [`CursorReader`] reads each table through one `NO SCROLL`
//! cursor in batches and commits the transaction after the last table.
//!
//! A batch is bounded by `maxProtocolBytes`, like every other query response:
//! it starts at one row per table and grows to a quarter of the limit divided
//! by the largest row read from the table so far, at most
//! [`MAX_BATCH_ROWS`] rows.

use std::{collections::VecDeque, num::NonZeroUsize, time::Duration};

use anyhow::{Context, Result};
use bytes::Bytes;
use postgres_types::Oid;

use crate::{
    quote_identifier, quote_literal,
    replication::{field, Connection},
    types::{ColumnInfo, RelationInfo, ReplicaIdentity},
    PostgresValue,
};

/// Most rows one fetch requests.
pub const MAX_BATCH_ROWS: usize = 1024;
/// A batch aims at this fraction of `maxProtocolBytes`, so later rows several
/// times larger than the largest seen still fit.
const BATCH_HEADROOM: usize = 4;
/// The cursor's name.
const CURSOR: &str = "drasi_snapshot";

/// Which relations a snapshot reads and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelationPolicy {
    /// The rows logical replication publishes, so a snapshot matches the
    /// change stream that follows it: regular, non-partitioned tables read
    /// `FROM ONLY`, without generated columns, with each column's own type.
    /// Used by the source's coordinated snapshots.
    Published,
    /// Every readable relation: regular and partitioned tables, views,
    /// materialized views and foreign tables, read `FROM` (with any child
    /// partitions) with every column; a domain column reads as its base type.
    /// Used by the standalone bootstrap provider.
    Readable,
}

impl RelationPolicy {
    /// The names and type OIDs of the columns the policy reads from
    /// `namespace.name`, in column order. Empty when the relation does not
    /// exist or the policy does not read it.
    pub async fn columns(
        self,
        connection: &mut Connection,
        namespace: &str,
        name: &str,
        max_bytes: NonZeroUsize,
    ) -> Result<Vec<(String, Oid)>> {
        let (namespace, name) = (quote_literal(namespace), quote_literal(name));
        let query = match self {
            Self::Published => format!(
                "SELECT a.attname, a.atttypid::text FROM pg_attribute a \
                 JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = {namespace} AND c.relname = {name} AND c.relkind = 'r' \
                 AND NOT c.relispartition AND NOT c.relhassubclass AND a.attnum > 0 \
                 AND NOT a.attisdropped AND a.attgenerated = '' ORDER BY a.attnum"
            ),
            Self::Readable => format!(
                "SELECT a.attname, CASE WHEN t.typtype='d' THEN t.typbasetype ELSE a.atttypid END::text \
                 FROM pg_attribute a JOIN pg_class c ON a.attrelid=c.oid \
                 JOIN pg_namespace n ON c.relnamespace=n.oid JOIN pg_type t ON a.atttypid=t.oid \
                 WHERE n.nspname={namespace} AND c.relname={name} AND c.relkind IN ('r','p','v','m','f') \
                 AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum"
            ),
        };
        connection
            .query_rows(query, max_bytes)
            .await?
            .iter()
            .map(|row| Ok((field(row, 0)?, field(row, 1)?.parse()?)))
            .collect()
    }

    fn from(self) -> &'static str {
        match self {
            Self::Published => "FROM ONLY",
            Self::Readable => "FROM",
        }
    }
}

/// One table a snapshot reads: its columns and the key columns that make up
/// element IDs (empty when the table has no key).
#[derive(Debug, Clone)]
pub struct SnapshotTable {
    pub relation: RelationInfo,
    pub keys: Vec<String>,
}

impl SnapshotTable {
    /// A table of `columns` (from [`RelationPolicy::columns`]) keyed by
    /// `keys`, each of which must be a read column.
    pub fn new(
        namespace: impl Into<String>,
        name: impl Into<String>,
        columns: Vec<(String, Oid)>,
        keys: Vec<String>,
    ) -> Result<Self> {
        anyhow::ensure!(
            keys.iter()
                .all(|key| columns.iter().any(|(column, _)| column == key)),
            "PostgreSQL snapshot key is not a selected column"
        );
        let columns = columns
            .into_iter()
            .map(|(name, type_oid)| ColumnInfo {
                is_key: keys.contains(&name),
                name,
                type_oid,
                type_modifier: -1,
            })
            .collect();
        Ok(Self {
            relation: RelationInfo {
                id: 0,
                namespace: namespace.into(),
                name: name.into(),
                replica_identity: ReplicaIdentity::Full,
                columns,
            },
            keys,
        })
    }

    /// The memory this table's metadata holds, which snapshots bound by
    /// `maxProtocolBytes` across their tables.
    pub fn metadata_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.relation.namespace.len()
            + self.relation.name.len()
            + self
                .relation
                .columns
                .iter()
                .map(|column| std::mem::size_of::<ColumnInfo>() + column.name.len())
                .sum::<usize>()
            + self
                .keys
                .iter()
                .map(|key| std::mem::size_of::<String>() + key.len())
                .sum::<usize>()
    }
}

/// One snapshot row and the table it belongs to.
pub struct SnapshotRow<'a> {
    pub table: &'a SnapshotTable,
    /// The row's values, in the table's column order.
    pub values: Vec<PostgresValue>,
}

type Row = Vec<Option<Bytes>>;

/// Reads snapshot tables through a cursor inside the caller's open
/// transaction.
pub struct CursorReader {
    policy: RelationPolicy,
    tables: VecDeque<SnapshotTable>,
    max_bytes: NonZeroUsize,
    io_timeout: Option<Duration>,
    opened: bool,
    finished: bool,
    rows: VecDeque<Row>,
    largest_row: usize,
}

impl CursorReader {
    /// A reader of `tables` under `policy`. Every query's response is
    /// bounded by `max_bytes`; with `io_timeout`, so is each query's time.
    pub fn new(
        policy: RelationPolicy,
        tables: VecDeque<SnapshotTable>,
        max_bytes: NonZeroUsize,
        io_timeout: Option<Duration>,
    ) -> Self {
        Self {
            policy,
            tables,
            max_bytes,
            io_timeout,
            opened: false,
            finished: false,
            rows: VecDeque::new(),
            largest_row: 0,
        }
    }

    /// The next row, or `None` once every table is read and the transaction
    /// is committed.
    pub async fn next(&mut self, connection: &mut Connection) -> Result<Option<SnapshotRow<'_>>> {
        loop {
            if let Some(row) = self.rows.pop_front() {
                let table = self
                    .tables
                    .front()
                    .context("PostgreSQL snapshot row without a table")?;
                return Ok(Some(SnapshotRow {
                    values: decode(table, row)?,
                    table,
                }));
            }
            if self.finished {
                return Ok(None);
            }
            let Some(table) = self.tables.front() else {
                self.query(connection, "COMMIT".into()).await?;
                self.finished = true;
                return Ok(None);
            };
            if !self.opened {
                let columns = table
                    .relation
                    .columns
                    .iter()
                    .map(|column| format!("{}::text", quote_identifier(&column.name)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let statement = format!(
                    "DECLARE {CURSOR} NO SCROLL CURSOR FOR SELECT {columns} {} {}.{}",
                    self.policy.from(),
                    quote_identifier(&table.relation.namespace),
                    quote_identifier(&table.relation.name)
                );
                self.query(connection, statement).await?;
                self.opened = true;
                self.largest_row = 0;
            }
            let batch = self.batch_rows();
            let rows = self
                .query(connection, format!("FETCH FORWARD {batch} FROM {CURSOR}"))
                .await?;
            if rows.is_empty() {
                self.query(connection, format!("CLOSE {CURSOR}")).await?;
                self.tables.pop_front();
                self.opened = false;
                continue;
            }
            anyhow::ensure!(
                rows.len() <= batch,
                "PostgreSQL cursor returned more rows than requested"
            );
            self.largest_row = rows
                .iter()
                .map(row_bytes)
                .fold(self.largest_row, usize::max);
            self.rows = rows.into();
        }
    }

    /// Rows the next fetch requests.
    fn batch_rows(&self) -> usize {
        match self.largest_row {
            0 => 1,
            largest => (self.max_bytes.get() / BATCH_HEADROOM / largest).clamp(1, MAX_BATCH_ROWS),
        }
    }

    async fn query(&self, connection: &mut Connection, statement: String) -> Result<Vec<Row>> {
        let query = connection.query_rows(statement, self.max_bytes);
        match self.io_timeout {
            Some(timeout) => Ok(tokio::time::timeout(timeout, query).await??),
            None => query.await,
        }
    }
}

/// A row's size as [`Connection::query_rows`] counts it against its limit.
fn row_bytes(row: &Row) -> usize {
    std::mem::size_of::<Row>()
        + row.len() * std::mem::size_of::<Option<Bytes>>()
        + row.iter().flatten().map(Bytes::len).sum::<usize>()
}

fn decode(table: &SnapshotTable, row: Row) -> Result<Vec<PostgresValue>> {
    anyhow::ensure!(
        row.len() == table.relation.columns.len(),
        "PostgreSQL snapshot column count changed"
    );
    row.iter()
        .zip(&table.relation.columns)
        .map(|(value, column)| match value {
            None => Ok(PostgresValue::Null),
            Some(bytes) => {
                crate::decode_text_to_postgres_value(std::str::from_utf8(bytes)?, column.type_oid)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(max_bytes: usize) -> CursorReader {
        CursorReader::new(
            RelationPolicy::Published,
            VecDeque::new(),
            NonZeroUsize::new(max_bytes).expect("nonzero"),
            None,
        )
    }

    #[test]
    fn batches_grow_from_one_row_within_a_quarter_of_the_byte_limit() {
        // Both copies used to fetch one row per round trip.
        let mut reader = reader(16 * 1024 * 1024);
        assert_eq!(reader.batch_rows(), 1);
        reader.largest_row = 100;
        assert_eq!(reader.batch_rows(), MAX_BATCH_ROWS);
        reader.largest_row = 64 * 1024;
        assert_eq!(reader.batch_rows(), 64);
        reader.largest_row = 16 * 1024 * 1024;
        assert_eq!(reader.batch_rows(), 1);
        let row: Row = vec![Some(Bytes::from_static(b"abc")), None];
        assert_eq!(
            row_bytes(&row),
            std::mem::size_of::<Row>() + 2 * std::mem::size_of::<Option<Bytes>>() + 3
        );
    }

    #[test]
    fn policies_read_their_relations_and_keys_must_be_read_columns() {
        assert_eq!(RelationPolicy::Published.from(), "FROM ONLY");
        assert_eq!(RelationPolicy::Readable.from(), "FROM");
        let table = SnapshotTable::new(
            "public",
            "t",
            vec![("id".into(), crate::INT4), ("name".into(), crate::TEXT)],
            vec!["id".into()],
        )
        .expect("keyed table");
        assert!(table.relation.columns[0].is_key && !table.relation.columns[1].is_key);
        assert!(table.metadata_bytes() > std::mem::size_of::<SnapshotTable>());
        assert!(SnapshotTable::new("public", "t", vec![], vec!["id".into()]).is_err());
        let values = decode(&table, vec![Some(Bytes::from_static(b"7")), None]).expect("decoded");
        assert!(matches!(
            values.as_slice(),
            [PostgresValue::Int4(7), PostgresValue::Null]
        ));
        assert!(decode(&table, vec![None]).is_err());
    }
}
