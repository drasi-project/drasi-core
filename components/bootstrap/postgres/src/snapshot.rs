// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Ordinary read-only PostgreSQL snapshots, independent of replication.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::{
    lifecycle::CancellationToken,
    workers::{SnapshotRun, SnapshotWorker},
    BootstrapLabels, BootstrapSnapshot, ChangeEnvelope, ComponentId, GraphChangeCodec,
    SecretString, StreamId, TableKey,
};
use drasi_core_types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_network_common::client_tls::ClientTls;
use drasi_plugin_sdk::{
    bootstrap::validate_subscriber_scope, QuiescentBootstrapProvider, SubscriberScope,
};
use drasi_postgres_common::{
    config::{default_tls_mode, TlsMode},
    replication::settings::{
        validate_client_tls, DEFAULT_IO_TIMEOUT_MS, DEFAULT_MAX_PROTOCOL_BYTES, DEFAULT_PORT,
    },
    replication::{connect_with_options, field, row_element, Connection, ConnectionOptions},
    snapshot::{CursorReader, RelationPolicy, SnapshotTable},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, VecDeque},
    num::{NonZeroU64, NonZeroUsize},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, Mutex as AsyncMutex},
    time::Instant,
};

/// Default `maxTables`.
pub(crate) const DEFAULT_MAX_TABLES: usize = 256;
/// Default `maxDurationMs`.
pub(crate) const DEFAULT_MAX_DURATION_MS: u64 = 300_000;

/// The standalone snapshot's configuration: one flat camelCase object.
/// `password` is the only secret. Unknown keys at any level are refused.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostgresBootstrapConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub database: String,
    pub user: String,
    #[serde(default)]
    pub password: SecretString,
    #[serde(default = "default_tls_mode")]
    pub ssl_mode: TlsMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<SecretString>,
    pub tables: Vec<String>,
    #[serde(default)]
    pub table_keys: Vec<TableKey>,
    #[serde(default = "default_max_tables")]
    pub max_tables: NonZeroUsize,
    #[serde(default = "default_max_protocol_bytes")]
    pub max_protocol_bytes: NonZeroUsize,
    #[serde(default = "default_io_timeout_ms")]
    pub io_timeout_ms: NonZeroU64,
    #[serde(default = "default_max_duration_ms")]
    pub max_duration_ms: NonZeroU64,
}

fn default_host() -> String {
    "localhost".into()
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_max_tables() -> NonZeroUsize {
    NonZeroUsize::new(DEFAULT_MAX_TABLES).expect("nonzero constant")
}
fn default_max_protocol_bytes() -> NonZeroUsize {
    NonZeroUsize::new(DEFAULT_MAX_PROTOCOL_BYTES).expect("nonzero constant")
}
fn default_io_timeout_ms() -> NonZeroU64 {
    NonZeroU64::new(DEFAULT_IO_TIMEOUT_MS).expect("nonzero constant")
}
fn default_max_duration_ms() -> NonZeroU64 {
    NonZeroU64::new(DEFAULT_MAX_DURATION_MS).expect("nonzero constant")
}

/// The published configuration: the source's own connection and key options
/// (from the shared `drasi_postgres_common::replication::definition`) plus
/// the snapshot's explicit table list and bounds, with the serde defaults.
pub fn definition() -> drasi_plugin_sdk::ConfigDefinition {
    use drasi_plugin_sdk::{ConfigDefinition, ConfigOption, ConfigType};
    const SHARED: [&str; 11] = [
        "host",
        "port",
        "database",
        "user",
        "password",
        "sslMode",
        "tlsCaPem",
        "tlsClientCertificatePem",
        "tlsClientPrivateKeyPem",
        "tableKeys",
        "maxProtocolBytes",
    ];
    let mut options: Vec<ConfigOption> = drasi_postgres_common::replication::definition::options()
        .into_iter()
        .filter(|option| SHARED.contains(&option.name()))
        .collect();
    options.extend([
        ConfigOption::new("tables", ConfigType::Array, true, "Tables to read, as schema.table (public may be omitted); at least one and at most maxTables."),
        ConfigOption::new("maxTables", ConfigType::Integer, false, "Most tables in the selection.").default(DEFAULT_MAX_TABLES as u64).minimum(1),
        ConfigOption::new("ioTimeoutMs", ConfigType::Integer, false, "Deadline for connecting and each catalog or row read.").default(DEFAULT_IO_TIMEOUT_MS).minimum(1),
        ConfigOption::new("maxDurationMs", ConfigType::Integer, false, "Deadline for the whole snapshot.").default(DEFAULT_MAX_DURATION_MS).minimum(1),
    ]);
    ConfigDefinition::try_new(options).expect("constant PostgreSQL snapshot configuration")
}

impl PostgresBootstrapConfig {
    /// Parses and statically validates a configuration.
    pub fn from_value(value: &serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value.clone())?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            self.port > 0
                && !self.host.is_empty()
                && !self.database.is_empty()
                && !self.user.is_empty(),
            "PostgreSQL snapshot requires host, port, database and user"
        );
        anyhow::ensure!(
            [
                &self.host,
                &self.database,
                &self.user,
                self.password.expose()
            ]
            .into_iter()
            .all(|value| !value.contains('\0')),
            "PostgreSQL connection fields cannot contain NUL"
        );
        anyhow::ensure!(
            self.max_protocol_bytes.get() >= 64,
            "invalid PostgreSQL protocol limit"
        );
        validate_client_tls(
            &self.client_tls(),
            self.ssl_mode,
            self.max_protocol_bytes.get(),
        )?;
        anyhow::ensure!(
            !self.tables.is_empty() && self.tables.len() <= self.max_tables.get(),
            "PostgreSQL snapshot requires an explicit table selection within maxTables"
        );
        let mut tables = BTreeSet::new();
        for table in &self.tables {
            let (schema, name) = table_name(table);
            anyhow::ensure!(
                !schema.is_empty()
                    && !name.is_empty()
                    && !table.contains('\0')
                    && tables.insert((schema, name)),
                "invalid or duplicate PostgreSQL snapshot table"
            );
        }
        let mut keys = BTreeSet::new();
        for key in &self.table_keys {
            let table = table_name(&key.table);
            anyhow::ensure!(
                tables.contains(&table)
                    && keys.insert(table)
                    && !key.key_columns.is_empty()
                    && key
                        .key_columns
                        .iter()
                        .all(|column| !column.is_empty() && !column.contains('\0'))
                    && key.key_columns.iter().collect::<BTreeSet<_>>().len()
                        == key.key_columns.len(),
                "invalid PostgreSQL snapshot key configuration"
            );
        }
        for duration in [self.io_timeout_ms, self.max_duration_ms] {
            Instant::now()
                .checked_add(Duration::from_millis(duration.get()))
                .context("PostgreSQL snapshot duration is not representable")?;
        }
        Ok(())
    }
    fn client_tls(&self) -> ClientTls {
        ClientTls::new(
            self.tls_ca_pem.as_deref(),
            self.tls_client_certificate_pem.as_deref(),
            self.tls_client_private_key_pem
                .as_ref()
                .map(SecretString::expose),
        )
    }
    fn timeout(&self) -> Duration {
        Duration::from_millis(self.io_timeout_ms.get())
    }
    fn options(&self) -> ConnectionOptions<'_> {
        ConnectionOptions {
            host: &self.host,
            port: self.port,
            database: &self.database,
            user: &self.user,
            password: self.password.expose(),
            ssl_mode: self.ssl_mode,
            tls: self.client_tls(),
            max_protocol_bytes: self.max_protocol_bytes,
            timeout: self.timeout(),
        }
    }
}

struct Shared {
    worker: SnapshotWorker<bool>,
    lifecycle: AsyncMutex<()>,
}

pub struct PostgresBootstrapProvider {
    source: ComponentId,
    stream: StreamId,
    config: Arc<PostgresBootstrapConfig>,
    labels: Option<BootstrapLabels>,
    shared: Arc<Shared>,
    pub(crate) subscriber_scope: Option<SubscriberScope>,
}

impl PostgresBootstrapProvider {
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

    /// Read only the configured tables whose label (`schema.table`, or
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
            drasi_contracts::labels_select(
                self.labels.as_ref(),
                &drasi_postgres_common::replication::schema::table_label(schema, table),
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
impl QuiescentBootstrapProvider for PostgresBootstrapProvider {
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
        self.shared.worker.join().await?;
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
            let label = drasi_postgres_common::replication::schema::table_label(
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

fn table_name(table: &str) -> (&str, &str) {
    table.split_once('.').unwrap_or(("public", table))
}
