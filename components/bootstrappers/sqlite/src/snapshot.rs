// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Read-only file snapshots using the SQLite source's identities.
//! The caller must order initialization before live writes; this provider does
//! not establish a source replay boundary. Use the source's paired snapshot for
//! coordinated persistent initialization.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::{
    lifecycle::CancellationToken,
    workers::{SnapshotRun, SnapshotWorker},
    BootstrapLabels, ChangeEnvelope, ComponentId, ComputationBootstrapSnapshot, GraphChangeCodec,
    StreamId,
};
use drasi_core_types::models::SourceChange;
use drasi_plugin_sdk::{QuiescentBootstrapProvider, Scope};
use drasi_sqlite_common::{read_table, read_table_schemas, validate_selection, TableKeyConfig};
use rusqlite::{limits::Limit, Connection, ErrorCode, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    num::{NonZeroU64, NonZeroUsize},
    ops::ControlFlow,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

#[cfg(test)]
mod tests;

/// Explicit bounds for a streamed file snapshot, not a whole-result row limit.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqliteBootstrapConfig {
    pub path: PathBuf,
    /// Empty selects all ordinary application tables in the main database.
    pub tables: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub table_keys: Vec<TableKeyConfig>,
    pub max_tables: NonZeroUsize,
    /// Bounds schema metadata and each emitted row independently.
    pub max_bytes: NonZeroUsize,
    pub max_duration_ms: NonZeroU64,
    pub output_capacity: NonZeroUsize,
    pub shutdown_timeout_ms: NonZeroU64,
}

impl SqliteBootstrapConfig {
    fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            !self.path.as_os_str().is_empty(),
            "SQLite snapshot needs a file path"
        );
        validate_selection(&self.tables, &self.table_keys)?;
        anyhow::ensure!(
            self.output_capacity.get() <= tokio::sync::Semaphore::MAX_PERMITS,
            "SQLite snapshot channel capacity exceeds Tokio's supported bound"
        );
        anyhow::ensure!(
            self.max_bytes.get() <= i32::MAX as usize,
            "SQLite snapshot byte limit must fit signed 32-bit lengths"
        );
        anyhow::ensure!(
            self.max_duration_ms.get() <= i32::MAX as u64,
            "SQLite snapshot duration exceeds its busy-timeout bound"
        );
        Instant::now()
            .checked_add(self.duration())
            .context("SQLite snapshot deadline is not representable")?;
        Instant::now()
            .checked_add(self.timeout())
            .context("SQLite snapshot cleanup deadline is not representable")?;
        Ok(())
    }

    fn duration(&self) -> Duration {
        Duration::from_millis(self.max_duration_ms.get())
    }

    fn timeout(&self) -> Duration {
        Duration::from_millis(self.shutdown_timeout_ms.get())
    }
}

/// A query-scoped, bounded, read-only snapshot. Each query needs its own provider.
pub struct SqliteBootstrapProvider {
    source: ComponentId,
    stream: StreamId,
    config: SqliteBootstrapConfig,
    labels: Option<BootstrapLabels>,
    shared: Arc<Shared>,
    pub(super) query_scope: Option<(Scope, ComponentId)>,
}

struct Shared {
    worker: SnapshotWorker<bool>,
    lifecycle: tokio::sync::Mutex<()>,
}

impl SqliteBootstrapProvider {
    pub fn new(
        source: ComponentId,
        stream: StreamId,
        config: SqliteBootstrapConfig,
    ) -> Result<Self> {
        config.validate()?;
        let timeout = config.timeout();
        Ok(Self {
            source,
            stream,
            config,
            labels: None,
            query_scope: None,
            shared: Arc::new(Shared {
                worker: SnapshotWorker::new("SQLite file snapshot", timeout),
                lifecycle: tokio::sync::Mutex::new(()),
            }),
        })
    }

    /// Read only the configured tables whose label (the table name) the query
    /// declares; `None` reads every configured table.
    pub fn with_labels(mut self, labels: Option<BootstrapLabels>) -> Self {
        self.labels = labels;
        self
    }
}

struct Reader {
    receiver: mpsc::Receiver<ChangeEnvelope>,
    shared: Arc<Shared>,
    run: SnapshotRun,
}

impl Reader {
    fn ensure_run(&self) -> Result<()> {
        anyhow::ensure!(
            self.shared.worker.is_current(&self.run),
            "SQLite file snapshot stream belongs to a stopped or retired worker"
        );
        Ok(())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.run.cancel();
    }
}

#[async_trait]
impl QuiescentBootstrapProvider for SqliteBootstrapProvider {
    fn validate_query_scope(
        &self,
        instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> Result<()> {
        if let Some((scope, query)) = &self.query_scope {
            anyhow::ensure!(
                scope.instance_id == instance_id
                    && scope.graph_id == graph_id
                    && query == component_id,
                "SQLite file snapshot belongs to another query"
            );
        }
        Ok(())
    }

    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        anyhow::ensure!(
            !self.shared.worker.is_owned().await,
            "SQLite file snapshot requires awaited cleanup before another snapshot"
        );
        let (outputs, receiver) = mpsc::channel(self.config.output_capacity.get());
        let deadline = Instant::now()
            .checked_add(self.config.duration())
            .context("SQLite snapshot deadline is not representable")?;
        let (source, stream, config, labels) = (
            self.source.clone(),
            self.stream.clone(),
            self.config.clone(),
            self.labels.clone(),
        );
        let run = self
            .shared
            .worker
            .spawn_blocking(move |shutdown| {
                SnapshotWork {
                    source,
                    stream,
                    config,
                    labels,
                    deadline,
                    outputs,
                    shutdown,
                }
                .read()
            })
            .await?;
        let reader = Reader {
            receiver,
            shared: self.shared.clone(),
            run,
        };
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures::stream::try_unfold(
                reader,
                |mut reader| async move {
                    reader.ensure_run()?;
                    if let Some(change) = reader.receiver.recv().await {
                        reader.ensure_run()?;
                        return Ok(Some((change, reader)));
                    }
                    let _lifecycle = reader.shared.lifecycle.lock().await;
                    reader.ensure_run()?;
                    anyhow::ensure!(
                        reader.shared.worker.join().await?.unwrap_or(false),
                        "SQLite file snapshot did not complete"
                    );
                    Ok(None)
                },
            )),
            watermarks: Vec::new(),
        })
    }

    async fn stop(&self) -> Result<()> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        self.shared.worker.cancel();
        self.shared.worker.join().await?;
        Ok(())
    }
}

struct SnapshotWork {
    source: ComponentId,
    stream: StreamId,
    config: SqliteBootstrapConfig,
    labels: Option<BootstrapLabels>,
    deadline: Instant,
    outputs: mpsc::Sender<ChangeEnvelope>,
    shutdown: CancellationToken,
}

impl SnapshotWork {
    fn read(mut self) -> Result<bool> {
        let result = self.read_inner();
        if let Err(error) = &result {
            if self.shutdown.is_cancelled()
                && matches!(
                    error.downcast_ref::<rusqlite::Error>(),
                    Some(rusqlite::Error::SqliteFailure(error, _))
                        if error.code == ErrorCode::OperationInterrupted
                )
            {
                return Ok(false);
            }
        }
        result
    }

    fn read_inner(&mut self) -> Result<bool> {
        if self.shutdown.is_cancelled() {
            return Ok(false);
        }
        self.check_deadline()?;
        let connection =
            Connection::open_with_flags(&self.config.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .context("opening SQLite snapshot file read-only")?;
        connection.busy_timeout(self.deadline.saturating_duration_since(Instant::now()))?;
        connection.set_limit(
            Limit::SQLITE_LIMIT_LENGTH,
            i32::try_from(self.config.max_bytes.get())?,
        );
        let shutdown = self.shutdown.clone();
        let deadline = self.deadline;
        connection.progress_handler(
            1000,
            Some(move || shutdown.is_cancelled() || Instant::now() >= deadline),
        );
        let file: String = connection.query_row(
            "SELECT file FROM pragma_database_list WHERE name='main'",
            [],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            !file.is_empty(),
            "SQLite file snapshot cannot read an in-memory database"
        );
        connection.execute_batch("BEGIN DEFERRED")?;
        let tables = read_table_schemas(
            &connection,
            &self.config.tables,
            &self.config.table_keys,
            self.config.max_tables.get(),
            self.config.max_bytes.get(),
        )?;
        for table in self
            .config
            .tables
            .iter()
            .chain(self.config.table_keys.iter().map(|key| &key.table))
        {
            anyhow::ensure!(
                tables.contains_key(table),
                "SQLite snapshot table '{table}' is missing or unsupported"
            );
        }
        let timestamp = u64::try_from(chrono::Utc::now().timestamp_millis())?;
        let mut ordinal = 0u64;
        let runtime = tokio::runtime::Handle::current();
        let source = self.source.clone();
        // A row's label is its table's name: the query's labels select tables
        // within the configured selection, which stays the upper bound.
        let labels = self.labels.clone();
        for (name, table) in tables.into_iter().filter(|(name, _)| {
            drasi_sqlite_common::execution::table_selected(labels.as_ref(), name)
        }) {
            let outcome = read_table(
                &connection,
                source.as_str(),
                &name,
                &table,
                timestamp,
                |element| {
                    if self.shutdown.is_cancelled() {
                        return Ok(ControlFlow::Break(()));
                    }
                    self.check_deadline()?;
                    let change = SourceChange::Insert { element };
                    anyhow::ensure!(
                        bincode::serialized_size(&change)? <= self.config.max_bytes.get() as u64,
                        "SQLite file snapshot row exceeds byte limit"
                    );
                    ordinal = ordinal
                        .checked_add(1)
                        .context("SQLite file snapshot ordinal exhausted")?;
                    let change = GraphChangeCodec::encode_change(
                        change,
                        self.stream.clone(),
                        ordinal,
                        None,
                    )?;
                    let sent = runtime.block_on(async {
                    tokio::time::timeout_at(self.deadline, async {
                        tokio::select! {
                            biased;
                            _ = self.shutdown.cancelled() => Ok(false),
                            result = self.outputs.send(change) => result.map(|_| true).context("SQLite file snapshot receiver closed"),
                        }
                    }).await.context("SQLite file snapshot deadline exceeded")?
                })?;
                    Ok(if sent {
                        ControlFlow::Continue(())
                    } else {
                        ControlFlow::Break(())
                    })
                },
            )?;
            if outcome.is_break() {
                return Ok(false);
            }
        }
        self.check_deadline()?;
        connection.execute_batch("ROLLBACK")?;
        Ok(!self.shutdown.is_cancelled())
    }

    fn check_deadline(&self) -> Result<()> {
        anyhow::ensure!(
            Instant::now() < self.deadline,
            "SQLite file snapshot deadline exceeded"
        );
        Ok(())
    }
}
