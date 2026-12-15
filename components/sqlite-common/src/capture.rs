// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Shared SQLite execution and change capture (the change journal) without
//! graph, query, storage owners or a plugin ABI.

use anyhow::{Context, Result};
use drasi_contracts::SourceTransactionLimits;
use std::{
    num::{NonZeroU64, NonZeroUsize},
    path::PathBuf,
    time::Duration,
};

pub mod error;
pub mod handle;
pub mod identity;
pub mod journal;
pub mod progress;
pub mod runtime;
pub mod schema;
pub mod snapshot;
pub mod subscribers;
pub mod worker;
pub use crate::SqliteParam;
pub use error::{SqlitePaused, SqliteStopping};
pub use handle::{SqliteHandle, SqliteTransactionHandle};
pub type SqliteRow = serde_json::Map<String, serde_json::Value>;

/// The coordination protocol of a replay source and its paired
/// `drasi.bootstrap-provider/sqlite-coordinated` providers.
pub const PROTOCOL_SQLITE_COORDINATED_SNAPSHOT: &str = "drasi.protocol.sqlite.coordinated-snapshot";

/// Version of the coordination protocol.
pub const PROTOCOL_VERSION: u32 = 1;

/// The coordination protocol of a journal source.
pub fn coordination_protocol() -> drasi_contracts::BootstrapProtocol {
    drasi_contracts::BootstrapProtocol::new(PROTOCOL_SQLITE_COORDINATED_SNAPSHOT, PROTOCOL_VERSION)
}

/// The element identities a source or file snapshot produces for `tables`
/// and `table_keys`, as the graph compares them.
pub fn element_identity(
    tables: &[String],
    table_keys: &[crate::TableKey],
) -> Result<drasi_contracts::ElementIdentity> {
    Ok(drasi_contracts::ElementIdentity {
        scheme: crate::PROTOCOL_SQLITE_ELEMENTS.into(),
        binding: crate::element_identity_binding(tables, table_keys)?,
    })
}

/// Where a source's replay progress is bound, which decides its declared
/// description.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqliteProgress {
    /// No replay: the source keeps no progress.
    None,
    /// The journal replays from one query's cursor (`source_progress`).
    Single,
}

/// The declaration a SQLite source with `descriptor` makes. Outputs carry
/// only source replay progress, so they claim no producer identity. A
/// journal replays from cursors kept in the bound progress, so the source
/// then provides `persistence` and requires it of its `source_progress` slot
/// (the graph refuses a volatile binding), and its output is restartable: a
/// subscriber that kept its position resumes exactly after it. The journal
/// tables are bound to the source's ID, so a journal also requires stable
/// component IDs. Without a journal the source keeps no progress and claims
/// nothing.
pub fn declaration(
    progress: SqliteProgress,
    descriptor: &drasi_contracts::ComponentDescriptor,
) -> drasi_contracts::InstanceDeclaration {
    use drasi_contracts::{Capability, Claim, InstanceDeclaration};
    if progress == SqliteProgress::None {
        return InstanceDeclaration::undeclared();
    }
    InstanceDeclaration::undeclared()
        .providing(Claim::component(Capability::Persistence))
        .providing_on_outputs(descriptor, Capability::RestartableOutput)
        .requiring(Claim::slot(Capability::Persistence, "source_progress"))
        .requiring(Claim::component(Capability::StableComponentIds))
}

/// The lists of a SQLite journal source ([`declaration`]): every instance
/// keeps a journal.
pub fn kind_capabilities() -> drasi_contracts::KindCapabilities {
    use drasi_contracts::{Capability, Claim, KindCapabilities};
    KindCapabilities::new()
        .with_provides(Claim::component(Capability::Persistence))
        .with_provides(Claim::any_output(Capability::RestartableOutput))
        .with_requires(Claim::slot(Capability::Persistence, "source_progress"))
        .with_requires(Claim::component(Capability::StableComponentIds))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqliteOutput {
    /// Ordinary graph changes. No durable source replay or atomic query visibility.
    Changes,
    /// Complete source transactions, for an explicitly transaction-enabled query.
    Transactions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqliteReplayConfig {
    pub max_transactions: NonZeroUsize,
    pub max_bytes: NonZeroUsize,
    /// While every subscriber is stopped, the journal keeps at most this many
    /// payload bytes and retires the oldest beyond it; `None` keeps up to
    /// `max_bytes`. A full journal then retires its oldest records instead of
    /// failing a write.
    pub stopped_history_limit_bytes: Option<u64>,
}

/// Explicit bounds apply to SQL admission, captured transactions and read results.
/// Neither output mode enables persistent delivery by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqliteConfig {
    pub path: Option<PathBuf>,
    /// Empty means all ordinary main-database tables.
    pub tables: Vec<String>,
    /// Explicit element-key columns; otherwise use the primary key or rowid.
    pub table_keys: Vec<crate::TableKey>,
    pub output: SqliteOutput,
    /// Opt-in source-owned transaction journal. Requires a file and actual
    /// persistent query progress, supplied to a replayable constructor.
    pub replay: Option<SqliteReplayConfig>,
    pub transactions: SourceTransactionLimits,
    pub max_sql_bytes: NonZeroUsize,
    pub command_capacity: NonZeroUsize,
    pub output_capacity: NonZeroUsize,
    pub shutdown_timeout_ms: NonZeroU64,
}

/// Per-connection behaviour that is not part of
/// [`SqliteConfig`]. Every connection the source opens (the live worker
/// and coordinated snapshot workers) applies the same options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SqliteConnectionOptions {
    /// SQL run once on each newly opened connection, before the authorizer and
    /// capture hooks are installed. It may create tables, indexes, views and
    /// triggers and set pragmas; it may not touch `__drasi_*` objects, attach
    /// databases or load extensions. Its changes are not captured.
    pub init_sql: Option<String>,
    /// Opt in to `journal_mode=WAL` for a file database without a source
    /// journal. Replay modes always use `journal_mode=DELETE` with an
    /// exclusive lock.
    pub wal: bool,
}

impl SqliteConnectionOptions {
    pub fn validate(&self, config: &SqliteConfig) -> Result<()> {
        if let Some(sql) = &self.init_sql {
            drasi_contracts::ConfigurationRefusal::ensure(
                !sql.trim().is_empty(),
                "initSql",
                "SQLite initSql must not be empty",
            )?;
            drasi_contracts::ConfigurationRefusal::ensure(
                !sql.contains('\0'),
                "initSql",
                "SQLite initSql contains NUL",
            )?;
            drasi_contracts::ConfigurationRefusal::ensure(
                sql.len() <= config.max_sql_bytes.get(),
                "initSql",
                "SQLite initSql exceeds maxSqlBytes",
            )?;
        }
        anyhow::ensure!(
            !self.wal || (config.path.is_some() && config.replay.is_none()),
            "SQLite WAL mode requires a file database without a source journal"
        );
        Ok(())
    }
}

impl SqliteConfig {
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            self.command_capacity.get() <= tokio::sync::Semaphore::MAX_PERMITS
                && self.output_capacity.get() <= tokio::sync::Semaphore::MAX_PERMITS,
            "SQLite channel capacity exceeds Tokio's supported bound"
        );
        anyhow::ensure!(
            self.transactions.max_duration_ms.get() <= i32::MAX as u64,
            "SQLite transaction duration exceeds its busy-timeout bound"
        );
        anyhow::ensure!(
            self.command_capacity.get() >= 2,
            "SQLite command capacity must be at least two"
        );
        anyhow::ensure!(
            self.max_sql_bytes.get() <= i32::MAX as usize
                && self.transactions.max_bytes.get() <= i32::MAX as usize,
            "SQLite byte limits must fit signed 32-bit lengths"
        );
        crate::validate_selection(&self.tables, &self.table_keys)?;
        tokio::time::Instant::now()
            .checked_add(self.transactions.duration())
            .context("SQLite transaction deadline is not representable")?;
        tokio::time::Instant::now()
            .checked_add(self.timeout())
            .context("SQLite cleanup deadline is not representable")?;
        Ok(())
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.shutdown_timeout_ms.get())
    }
}
