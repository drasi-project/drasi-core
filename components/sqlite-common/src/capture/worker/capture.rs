// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The capture state of the database connection: the pre-update and
//! authorization hooks and savepoints.

use super::*;

#[derive(Clone)]
pub(super) enum Savepoint {
    Begin(String),
    Rollback(String),
    Release(String),
}

#[derive(Default)]
pub(super) struct AuthorizationState {
    pub(super) internal: bool,
    pub(super) scoped: bool,
    pub(super) savepoint: Option<Savepoint>,
}

pub(super) struct Capture {
    pub(super) source: ComponentId,
    pub(super) tables: BTreeMap<String, Table>,
    pub(super) changes: Vec<SourceChange>,
    pub(super) bytes: u64,
    pub(super) markers: Vec<(String, usize, u64)>,
    pub(super) failure: Option<anyhow::Error>,
    pub(super) limits: SourceTransactionLimits,
    pub(super) deadline: Option<Instant>,
    pub(super) timestamp: DateTime<Utc>,
}

impl Capture {
    pub(super) fn push(&mut self, change: SourceChange) -> Result<()> {
        anyhow::ensure!(
            self.changes.len() < self.limits.max_changes.get(),
            "SQLite transaction change limit exceeded"
        );
        let bytes = self
            .bytes
            .checked_add(bincode::serialized_size(&change)?)
            .context("SQLite transaction byte count overflow")?;
        anyhow::ensure!(
            bytes <= self.limits.max_bytes.get() as u64,
            "SQLite transaction byte limit exceeded"
        );
        self.bytes = bytes;
        self.changes.push(change);
        Ok(())
    }
    pub(super) fn clear(&mut self) {
        self.changes.clear();
        self.bytes = 0;
        self.markers.clear();
        self.failure = None;
        self.deadline = None;
    }
    pub(super) fn savepoint(&mut self, command: Savepoint) -> Result<()> {
        let (name, release) = match command {
            Savepoint::Begin(name) => {
                anyhow::ensure!(
                    self.markers.len() < self.limits.max_changes.get(),
                    "SQLite savepoint limit exceeded"
                );
                self.markers.push((name, self.changes.len(), self.bytes));
                return Ok(());
            }
            Savepoint::Rollback(name) => (name, false),
            Savepoint::Release(name) => (name, true),
        };
        let index = self
            .markers
            .iter()
            .rposition(|(marker, _, _)| marker.eq_ignore_ascii_case(&name))
            .context("SQLite savepoint capture is inconsistent")?;
        if release {
            self.markers.truncate(index);
        } else {
            self.changes.truncate(self.markers[index].1);
            self.bytes = self.markers[index].2;
            self.markers.truncate(index + 1);
        }
        Ok(())
    }
    pub(super) fn capture(&mut self, name: &str, case: &PreUpdateCase) -> Result<()> {
        let table = self
            .tables
            .get(name)
            .context("SQLite write has no validated table schema")?
            .clone();
        let source = self.source.as_str();
        let time = u64::try_from(self.timestamp.timestamp_millis())?;
        let mut old = None;
        let mut new = None;
        match case {
            PreUpdateCase::Insert(row) => {
                new = Some(element(
                    source,
                    name,
                    &table,
                    time,
                    Some(row.get_new_row_id()),
                    row.get_column_count(),
                    |i| row.get_new_column_value(i),
                )?);
            }
            PreUpdateCase::Delete(row) => {
                old = Some(element(
                    source,
                    name,
                    &table,
                    time,
                    Some(row.get_old_row_id()),
                    row.get_column_count(),
                    |i| row.get_old_column_value(i),
                )?);
            }
            PreUpdateCase::Update {
                old_value_accessor: before,
                new_value_accessor: after,
            } => {
                old = Some(element(
                    source,
                    name,
                    &table,
                    time,
                    Some(before.get_old_row_id()),
                    before.get_column_count(),
                    |i| before.get_old_column_value(i),
                )?);
                new = Some(element(
                    source,
                    name,
                    &table,
                    time,
                    Some(after.get_new_row_id()),
                    after.get_column_count(),
                    |i| after.get_new_column_value(i),
                )?);
            }
            PreUpdateCase::Unknown => anyhow::bail!("unknown SQLite preupdate operation"),
        }
        match (old, new) {
            (None, Some(element)) => self.push(SourceChange::Insert { element })?,
            (Some(before), None) => self.push(SourceChange::Delete {
                metadata: before.metadata().clone(),
            })?,
            (Some(before), Some(after)) => {
                if before.reference() != after.reference() {
                    self.push(SourceChange::Delete {
                        metadata: before.metadata().clone(),
                    })?;
                    self.push(SourceChange::Insert { element: after })?;
                } else {
                    self.push(SourceChange::update(after))?;
                }
            }
            (None, None) => anyhow::bail!("empty SQLite row change"),
        }
        Ok(())
    }
}
