// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The checkpoint and binding a source's progress is validated against.

use super::*;

pub fn checkpoint(
    snapshot: &SourceProgressSnapshot,
    source: &ComponentId,
    binding: [u8; 32],
) -> Result<Option<Position>> {
    let Some(checkpoint) = snapshot
        .checkpoints
        .get(&SourceProgressKey::Source(source.clone()))
    else {
        return Ok(None);
    };
    let cursor = checkpoint
        .source_position
        .as_deref()
        .context("MySQL checkpoint has no cursor")?;
    anyhow::ensure!(
        cursor.len() <= drasi_contracts::MAX_SOURCE_POSITION_BYTES,
        "MySQL checkpoint cursor exceeds the supported position limit"
    );
    let position: Position = serde_json::from_slice(cursor)?;
    anyhow::ensure!(
        position.sequence()? == checkpoint.sequence,
        "MySQL checkpoint sequence mismatch"
    );
    if position.binding != binding {
        return Err(errors::schema_changed(
            "the committed MySQL cursor is bound to different selected tables, keys or binding format",
        ));
    }
    Ok(Some(position))
}

pub fn source_binding(
    config: &MySqlConfig,
    server: &str,
    tables: &Tables,
    source: &ComponentId,
    stream: &StreamId,
    progress: Option<&SourceProgressView>,
) -> Result<[u8; 32]> {
    Scope(progress.map(|owner| (owner.graph_id().to_owned(), source.as_str().to_owned())))
        .binding(config, server, tables, source, stream, false)
}

/// The binding hash (format v2): server, database, the selected table set
/// with each table's key columns and their declared types, source, stream,
/// configured start and scope. Non-key column changes do not change
/// it, so they never invalidate a committed cursor.
pub(super) fn binding(
    config: &MySqlConfig,
    server: &str,
    tables: &Tables,
    source: &ComponentId,
    stream: &StreamId,
    scope: (&str, Option<(&str, &str)>),
    positional: bool,
) -> Result<[u8; 32]> {
    #[derive(serde::Serialize)]
    #[serde(untagged)]
    enum StartBinding<'a> {
        Snapshot { mode: &'static str },
        Configured(&'a MySqlStartPosition),
    }
    let start = match &config.start {
        MySqlStartPosition::Snapshot { .. } => StartBinding::Snapshot { mode: "snapshot" },
        other => StartBinding::Configured(other),
    };
    let facts = tables
        .iter()
        .map(|(table, columns)| {
            Ok((
                table.as_str(),
                catalog::key_facts(config, table, columns, positional)?,
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(&(
        scope.0,
        server,
        &config.connection.database,
        facts,
        source.as_str(),
        stream.as_str(),
        start,
        scope.1,
    ))?);
    Ok(hash.finalize().into())
}

#[derive(Debug)]
pub enum SourceError {
    PositionUnavailable {
        source_id: ComponentId,
        requested: Bytes,
        earliest_available: Option<Bytes>,
    },
}
impl std::fmt::Display for SourceError {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PositionUnavailable { source_id, .. } => write!(
                output,
                "MySQL binlog position is unavailable for source {source_id}"
            ),
        }
    }
}
impl std::error::Error for SourceError {}
