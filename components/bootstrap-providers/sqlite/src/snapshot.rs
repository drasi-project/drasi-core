// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Read-only file snapshots using the SQLite source's identities.
//! The caller must order initialization before live writes; this provider does
//! not establish a source replay boundary. Use the source's paired snapshot for
//! coordinated persistent initialization.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    component::lifecycle::CancellationToken,
    runtime::workers::{SnapshotRun, SnapshotWorker},
    BootstrapLabels, BootstrapSnapshot, ChangeEnvelope, ComponentId, GraphChangeCodec, StreamId,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{validate_subscriber_scope, QuiescentBootstrapProvider, SubscriberScope};
use drasi_sqlite_common::{read_table, read_table_schemas};
use rusqlite::{limits::Limit, Connection, ErrorCode, OpenFlags};
use std::{ops::ControlFlow, sync::Arc};
use tokio::{sync::mpsc, time::Instant};

#[cfg(test)]
mod tests;

use crate::config::SqliteBootstrapConfig;

/// A query-scoped, bounded, read-only snapshot. Each query needs its own provider.
pub struct SqliteSnapshot {
    source: ComponentId,
    stream: StreamId,
    config: SqliteBootstrapConfig,
    labels: Option<BootstrapLabels>,
    shared: Arc<Shared>,
    pub(super) subscriber_scope: Option<SubscriberScope>,
}

/// What the provider and its snapshot stream share: the owned reader, whose
/// run reports whether the snapshot completed, and the lock that orders
/// `snapshot`, the stream's final join and `stop`.
struct Shared {
    worker: SnapshotWorker<bool>,
    lifecycle: tokio::sync::Mutex<()>,
}

impl SqliteSnapshot {
    /// Creates a provider emitting in `source`'s namespace and `stream`.
    ///
    /// # Errors
    ///
    /// Returns an error if `config` is invalid.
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
            subscriber_scope: None,
            shared: Arc::new(Shared {
                worker: SnapshotWorker::new("SQLite file snapshot", timeout),
                lifecycle: tokio::sync::Mutex::new(()),
            }),
        })
    }

    /// Reads only the configured tables whose label (the table name) the query
    /// declares; `None` reads every configured table.
    pub fn with_labels(mut self, labels: Option<BootstrapLabels>) -> Self {
        self.labels = labels;
        self
    }
}

/// The snapshot stream's side of a run; dropping it cancels the run.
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
impl QuiescentBootstrapProvider for SqliteSnapshot {
    fn validate_subscriber_scope(
        &self,
        instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> Result<()> {
        validate_subscriber_scope(
            self.subscriber_scope.as_ref(),
            instance_id,
            graph_id,
            component_id,
            "SQLite file snapshot",
        )
    }

    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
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
        Ok(BootstrapSnapshot {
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
        if let Err(error) = self.shared.worker.join().await {
            // A worker still owned did not stop in time; one that is gone
            // failed, and its stream and the worker already reported that.
            if self.shared.worker.is_owned().await {
                return Err(error);
            }
            drasi_plugin_sdk::log::debug!(
                "SQLite file snapshot failure seen again at stop: {error:#}"
            );
        }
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
        for (name, table) in tables
            .into_iter()
            .filter(|(name, _)| drasi_plugin_sdk::contracts::labels_select(labels.as_ref(), name))
        {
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
