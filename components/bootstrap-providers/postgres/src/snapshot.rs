// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Standalone read-only PostgreSQL snapshots, independent of replication.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    component::lifecycle::CancellationToken,
    runtime::workers::{SnapshotRun, SnapshotWorker},
    BootstrapLabels, BootstrapSnapshot, ChangeEnvelope, ComponentId, GraphChangeCodec, StreamId,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_plugin_sdk::{validate_subscriber_scope, QuiescentBootstrapProvider, SubscriberScope};
use drasi_postgres_common::{
    capture::{connect_with_options, field, row_element, Connection},
    snapshot::{CursorReader, RelationPolicy, SnapshotTable},
};
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, Mutex as AsyncMutex},
    time::Instant,
};

use crate::config::PostgresBootstrapConfig;

struct Shared {
    worker: SnapshotWorker<bool>,
    lifecycle: AsyncMutex<()>,
}

/// A query-scoped, read-only PostgreSQL snapshot over the configured tables.
pub struct PostgresSnapshot {
    source: ComponentId,
    stream: StreamId,
    config: Arc<PostgresBootstrapConfig>,
    labels: Option<BootstrapLabels>,
    shared: Arc<Shared>,
    pub(crate) subscriber_scope: Option<SubscriberScope>,
}

impl PostgresSnapshot {
    /// Creates a provider emitting in `source`'s namespace and `stream`.
    ///
    /// # Errors
    ///
    /// Returns an error if `config` is invalid.
    pub fn new(
        source: ComponentId,
        stream: StreamId,
        config: PostgresBootstrapConfig,
    ) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            source,
            stream,
            shared: Arc::new(Shared {
                worker: SnapshotWorker::new("PostgreSQL snapshot", config.timeout()),
                lifecycle: AsyncMutex::new(()),
            }),
            config: Arc::new(config),
            labels: None,
            subscriber_scope: None,
        })
    }

    /// Reads only the configured tables whose label (`schema.table`, or
    /// `table` in `public`) the query declares; `None` reads them all. The
    /// configured selection stays the upper bound.
    pub fn with_labels(mut self, labels: Option<BootstrapLabels>) -> Self {
        self.labels = labels;
        self
    }

    async fn begin(&self, deadline: Instant) -> Result<(Connection, Reader)> {
        let mut owner = connect_with_options(self.config.options(), false).await?;
        let connection = &mut owner;
        let rows = connection
            .query_rows(
                "SELECT floor(extract(epoch FROM pg_catalog.clock_timestamp()) * 1000)::bigint"
                    .into(),
                self.config.max_protocol_bytes,
            )
            .await?;
        let [row] = rows.as_slice() else {
            anyhow::bail!("missing PostgreSQL snapshot timestamp");
        };
        let timestamp = field(row, 0)?.parse::<u64>()?;
        connection
            .query_rows(
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY".into(),
                self.config.max_protocol_bytes,
            )
            .await?;
        let mut tables = VecDeque::new();
        let mut metadata_bytes = 0usize;
        for selected in self.config.tables.iter().filter(|selected| {
            let (schema, table) = table_name(selected);
            drasi_plugin_sdk::contracts::labels_select(
                self.labels.as_ref(),
                &drasi_postgres_common::capture::schema::table_label(schema, table),
            )
        }) {
            let (schema, table) = table_name(selected);
            let columns = RelationPolicy::Readable
                .columns(connection, schema, table, self.config.max_protocol_bytes)
                .await?;
            anyhow::ensure!(
                !columns.is_empty(),
                "PostgreSQL snapshot table '{selected}' has no readable columns"
            );
            let keys = match self
                .config
                .table_keys
                .iter()
                .find(|key| table_name(&key.table) == (schema, table))
            {
                Some(key) => key.key_columns.clone(),
                None => connection
                    .query_rows(
                        format!(
                            "SELECT * FROM ({}) AS keys WHERE schema_name='{}' AND table_name='{}'",
                            drasi_postgres_common::PRIMARY_KEY_QUERY,
                            schema.replace('\'', "''"),
                            table.replace('\'', "''"),
                        ),
                        self.config.max_protocol_bytes,
                    )
                    .await?
                    .iter()
                    .map(|row| field(row, 2))
                    .collect::<Result<Vec<_>>>()?,
            };
            if keys.is_empty() {
                log::warn!("PostgreSQL snapshot table '{selected}' has no key; rows receive snapshot-local IDs");
            }
            let table = SnapshotTable::new(schema, table, columns, keys)?;
            metadata_bytes = metadata_bytes
                .checked_add(table.metadata_bytes())
                .context("PostgreSQL snapshot metadata overflow")?;
            anyhow::ensure!(
                metadata_bytes <= self.config.max_protocol_bytes.get(),
                "PostgreSQL snapshot metadata exceeds configured byte limit"
            );
            tables.push_back(table);
        }
        Ok((
            owner,
            Reader {
                source: self.source.clone(),
                stream: self.stream.clone(),
                config: self.config.clone(),
                reader: CursorReader::new(
                    RelationPolicy::Readable,
                    tables,
                    self.config.max_protocol_bytes,
                    None,
                ),
                ordinal: 0,
                timestamp,
                deadline,
            },
        ))
    }
}

#[async_trait]
impl QuiescentBootstrapProvider for PostgresSnapshot {
    fn validate_subscriber_scope(
        &self,
        instance: &str,
        graph: &str,
        query: &ComponentId,
    ) -> Result<()> {
        validate_subscriber_scope(
            self.subscriber_scope.as_ref(),
            instance,
            graph,
            query,
            "PostgreSQL standalone snapshot",
        )
    }

    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        anyhow::ensure!(
            !self.shared.worker.is_owned().await,
            "PostgreSQL snapshot requires awaited cleanup before reuse"
        );
        let deadline = Instant::now() + Duration::from_millis(self.config.max_duration_ms.get());
        let (connection, reader) = tokio::time::timeout_at(
            deadline.min(Instant::now() + self.config.timeout()),
            self.begin(deadline),
        )
        .await
        .context("PostgreSQL snapshot initialization timed out")??;
        let (outputs, receiver) = mpsc::channel(1);
        let run = self
            .shared
            .worker
            .spawn(|shutdown| reader.run(connection, outputs, shutdown))
            .await?;
        let stream = Stream {
            receiver,
            shared: self.shared.clone(),
            run,
        };
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::try_unfold(
                stream,
                |mut stream| async move {
                    stream.ensure_running()?;
                    if let Some(change) = stream.receiver.recv().await {
                        return Ok(Some((change, stream)));
                    }
                    let _lifecycle = stream.shared.lifecycle.lock().await;
                    stream.ensure_running()?;
                    anyhow::ensure!(
                        stream.shared.worker.join().await?.unwrap_or(false),
                        "PostgreSQL snapshot did not complete"
                    );
                    Ok(None)
                },
            )),
            watermarks: Vec::new(),
        })
    }

    async fn stop(&self) -> Result<()> {
        self.shared.worker.cancel();
        let _lifecycle = tokio::time::timeout(self.config.timeout(), self.shared.lifecycle.lock())
            .await
            .context("PostgreSQL snapshot initialization cleanup timed out")?;
        self.shared.worker.cancel();
        if let Err(error) = self.shared.worker.join().await {
            // A worker still owned did not stop in time; one that is gone
            // failed, and its stream and the worker already reported that.
            if self.shared.worker.is_owned().await {
                return Err(error);
            }
            log::debug!("PostgreSQL snapshot failure seen again at stop: {error:#}");
        }
        Ok(())
    }
}

/// The snapshot stream's side of a run.
struct Stream {
    receiver: mpsc::Receiver<ChangeEnvelope>,
    shared: Arc<Shared>,
    run: SnapshotRun,
}

impl Stream {
    fn ensure_running(&self) -> Result<()> {
        anyhow::ensure!(
            self.shared.worker.is_current(&self.run),
            "PostgreSQL snapshot is stopped"
        );
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.run.cancel();
    }
}

/// The worker's side of a run: reads the snapshot transaction's rows.
struct Reader {
    source: ComponentId,
    stream: StreamId,
    config: Arc<PostgresBootstrapConfig>,
    reader: CursorReader,
    ordinal: u64,
    timestamp: u64,
    deadline: Instant,
}

impl Reader {
    /// Reads every row into `outputs`: `true` once the snapshot completed,
    /// `false` when it was cancelled. Each read is bounded by `ioTimeoutMs`
    /// and the snapshot's deadline.
    async fn run(
        mut self,
        mut connection: Connection,
        outputs: mpsc::Sender<ChangeEnvelope>,
        shutdown: CancellationToken,
    ) -> Result<bool> {
        loop {
            let read = tokio::time::timeout_at(
                self.deadline.min(Instant::now() + self.config.timeout()),
                self.read(&mut connection),
            );
            let change = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return Ok(false),
                result = read => result.context("PostgreSQL snapshot read timed out")??,
            };
            let Some(change) = change else {
                return Ok(true);
            };
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => return Ok(false),
                sent = outputs.send(change) => sent.context("PostgreSQL snapshot stream closed")?,
            }
        }
    }

    async fn read(&mut self, connection: &mut Connection) -> Result<Option<ChangeEnvelope>> {
        let Some(row) = self.reader.next(connection).await? else {
            return Ok(None);
        };
        let (table, values) = (row.table, row.values);
        let element = if table.keys.is_empty() {
            let mut properties = ElementPropertyMap::new();
            for (column, value) in table.relation.columns.iter().zip(&values) {
                properties.insert(&column.name, value.to_element_value());
            }
            let label = drasi_postgres_common::capture::schema::table_label(
                &table.relation.namespace,
                &table.relation.name,
            );
            Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new(
                        self.source.as_str(),
                        &format!("{label}:{}", uuid::Uuid::new_v4()),
                    ),
                    labels: Arc::from([Arc::from(label)]),
                    effective_from: self.timestamp,
                },
                properties,
            }
        } else {
            row_element(
                &self.source,
                &table.relation,
                &table.keys,
                &values,
                self.timestamp,
            )?
        };
        self.ordinal = self
            .ordinal
            .checked_add(1)
            .context("snapshot ordinal exhausted")?;
        Ok(Some(GraphChangeCodec::encode_change(
            SourceChange::Insert { element },
            self.stream.clone(),
            self.ordinal,
            None,
        )?))
    }
}

pub(crate) fn table_name(table: &str) -> (&str, &str) {
    table.split_once('.').unwrap_or(("public", table))
}
