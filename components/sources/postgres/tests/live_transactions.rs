// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use anyhow::{Context, Result};
use direct::PostgresTransactionSource;
use drasi_core::computation::ComputationIndexProvider;
use drasi_host_sdk::computation::PluginLibrary;
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::{
    computation::v1::*,
    workers::{join_owned_worker, spawn_owned_worker, WorkerCompletion},
};
use drasi_source_postgres::{PostgresTransactionConfig, SslMode};
use std::{
    collections::BTreeMap,
    num::{NonZeroU64, NonZeroUsize},
    path::Path,
    sync::Arc,
    time::Duration,
};
use testcontainers::{
    core::{wait::LogWaitStrategy, ContainerPort, WaitFor},
    runners::AsyncRunner,
    ContainerAsync, GenericImage, ImageExt,
};
use tokio::sync::RwLock;
use tokio_postgres::{Client, NoTls};

#[path = "live_transactions/direct.rs"]
mod direct;
#[path = "live_transactions/libraries.rs"]
mod libraries;
#[path = "live_transactions/plain_rows.rs"]
mod plain_rows;
#[path = "live_transactions/production.rs"]
mod production;
#[path = "live_transactions/recovery.rs"]
mod recovery;
#[path = "live_transactions/snapshot.rs"]
mod snapshot;
#[path = "live_transactions/storedproc.rs"]
mod storedproc;
#[path = "live_transactions/subscribers.rs"]
mod subscribers;
#[path = "live_transactions/tls.rs"]
mod tls;

struct Database {
    /// The container this test owns; `None` when attached to another
    /// process's database.
    container: Option<ContainerAsync<GenericImage>>,
    client: Option<Client>,
    driver: RwLock<Option<tokio::task::JoinHandle<std::result::Result<(), tokio_postgres::Error>>>>,
    config: PostgresTransactionConfig,
}

impl Database {
    async fn new() -> Result<Self> {
        let container = GenericImage::new("postgres", "16-alpine")
            .with_exposed_port(ContainerPort::Tcp(5432))
            .with_wait_for(WaitFor::log(
                LogWaitStrategy::stdout_or_stderr("database system is ready to accept connections")
                    .with_times(2),
            ))
            .with_env_var("POSTGRES_PASSWORD", "postgres")
            .with_cmd(["-c", "wal_level=logical", "-c", "wal_sender_timeout=1500"])
            .with_container_name(format!("s6pg-live-{}", uuid::Uuid::new_v4().simple()))
            .start()
            .await?;
        Self::from_container(container).await
    }

    /// A database whose host port stays the same when its container is
    /// restarted, so a running source reconnects to it.
    async fn with_fixed_port() -> Result<Self> {
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        let container = GenericImage::new("postgres", "16-alpine")
            .with_wait_for(WaitFor::log(
                LogWaitStrategy::stdout_or_stderr("database system is ready to accept connections")
                    .with_times(2),
            ))
            .with_mapped_port(port, ContainerPort::Tcp(5432))
            .with_env_var("POSTGRES_PASSWORD", "postgres")
            .with_cmd([
                "-c",
                "wal_level=logical",
                "-c",
                "wal_sender_timeout=1500",
                "-c",
                "fsync=on",
                "-c",
                "synchronous_commit=on",
            ])
            .with_container_name(format!("s8pg-crash-{}", uuid::Uuid::new_v4().simple()))
            .start()
            .await?;
        Self::from_container(container).await
    }

    /// Kills the database server at once and starts it again on the same
    /// data and port.
    async fn crash_and_restart(&mut self) -> Result<()> {
        let container = self
            .container
            .as_ref()
            .context("the test's own container")?;
        self.client.take();
        container.stop_with_timeout(Some(0)).await?;
        if let Some(driver) = self.driver.get_mut().take() {
            driver.abort();
            let _ = driver.await;
        }
        container.start().await?;
        let mut settings = tokio_postgres::Config::new();
        settings
            .host(&self.config.host)
            .port(self.config.port)
            .user("postgres")
            .password("postgres")
            .dbname("postgres");
        let (client, connection) = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                match settings.connect(NoTls).await {
                    Ok(connected) => return connected,
                    Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                }
            }
        })
        .await
        .context("the restarted database accepts connections")?;
        spawn_owned_worker(&self.driver, connection).await?;
        self.client = Some(client);
        Ok(())
    }

    /// A client of the database another process created, with its settings.
    async fn attach(config: PostgresTransactionConfig) -> Result<Self> {
        let mut settings = tokio_postgres::Config::new();
        settings
            .host(&config.host)
            .port(config.port)
            .user(&config.user)
            .password(&config.password)
            .dbname(&config.database);
        let (client, connection) = settings.connect(NoTls).await?;
        let driver = RwLock::new(None);
        spawn_owned_worker(&driver, connection).await?;
        Ok(Self {
            container: None,
            client: Some(client),
            driver,
            config,
        })
    }

    async fn from_container(container: ContainerAsync<GenericImage>) -> Result<Self> {
        let host = container.get_host().await?.to_string();
        let port = container.get_host_port_ipv4(5432).await?;
        let mut settings = tokio_postgres::Config::new();
        settings
            .host(&host)
            .port(port)
            .user("postgres")
            .password("postgres")
            .dbname("postgres");
        let (client, connection) = settings.connect(NoTls).await?;
        let driver = RwLock::new(None);
        spawn_owned_worker(&driver, connection).await?;
        client
            .batch_execute(
                "CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE PUBLICATION live_publication FOR TABLE person WITH (publish = 'insert, update, delete');",
            )
            .await?;
        let row = client
            .query_one(
                "SELECT lsn::text FROM pg_create_logical_replication_slot('live_slot', 'pgoutput')",
                &[],
            )
            .await?;
        let mut config =
            PostgresTransactionConfig::new(host, port, "postgres", "postgres", "live_publication")
                .with_external_slot("live_slot");
        config.password = "postgres".into();
        config.tables = vec!["person".into()];
        config.ssl_mode = SslMode::Prefer;
        config.start_lsn = Some(row.get(0));
        config.max_transaction_changes = size(16);
        config.max_transaction_bytes = size(1 << 20);
        config.max_transaction_duration_ms = NonZeroU64::new(5000).expect("duration");
        config.max_protocol_bytes = size(1 << 20);
        config.io_timeout_ms = NonZeroU64::new(5000).expect("timeout");
        config.feedback_interval_ms = NonZeroU64::new(100).expect("heartbeat");
        Ok(Self {
            container: Some(container),
            client: Some(client),
            driver,
            config,
        })
    }
    fn client(&self) -> &Client {
        self.client.as_ref().expect("live database client")
    }
    async fn feedback(&self) -> Result<String> {
        Ok(self.client().query_one(
            "SELECT confirmed_flush_lsn::text FROM pg_replication_slots WHERE slot_name = 'live_slot'", &[],
        ).await?.get(0))
    }
    async fn wait_feedback(&self, position: u64) -> Result<()> {
        self.wait_slot_feedback("live_slot", position).await
    }
    async fn wait_slot_feedback(&self, slot: &str, position: u64) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let value: String = self.client().query_one(
                    "SELECT confirmed_flush_lsn::text FROM pg_replication_slots WHERE slot_name = $1", &[&slot],
                ).await?.get(0);
                if lsn(&value) == position {
                    return Result::<()>::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await??;
        Ok(())
    }
    async fn shutdown(mut self) -> Result<()> {
        self.client.take();
        match join_owned_worker(self.driver.get_mut(), Duration::from_secs(5)).await? {
            WorkerCompletion::Completed(result) => result?,
            other => anyhow::bail!("database driver was not joined: {other:?}"),
        }
        if let Some(container) = &self.container {
            container.stop().await?;
        }
        Ok(())
    }
}

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("positive limit")
}
/// The flat configuration: `stream`, the settings fields and any
/// mode fields in `extra`.
fn flat(config: &PostgresTransactionConfig, extra: serde_json::Value) -> serde_json::Value {
    let mut value = serde_json::to_value(config).expect("serializable settings");
    let object = value.as_object_mut().expect("settings object");
    object.insert("stream".into(), serde_json::json!("changes"));
    for (key, field) in extra.as_object().expect("extra object") {
        object.insert(key.clone(), field.clone());
    }
    value
}

/// Specification fields for the flat settings: literals, except `password`,
/// which references `secret` (a resolver returning the password).
fn settings_fields(
    config: &PostgresTransactionConfig,
    secret: &ResourceId,
) -> Vec<(String, ConfigurationValue)> {
    let mut fields = Vec::new();
    for (key, value) in serde_json::to_value(config)
        .expect("serializable settings")
        .as_object()
        .expect("settings object")
    {
        if key == "password" {
            fields.push((
                key.clone(),
                ConfigurationValue::Reference {
                    resource: secret.clone(),
                    key: "postgres".into(),
                    secret: true,
                },
            ));
        } else {
            fields.push((key.clone(), ConfigurationValue::Literal(value.clone())));
        }
    }
    fields
}

/// A coordinated provider opened as the graph pairs it: by the in-process
/// source factory's coordinator for `source`, from the source's own flat
/// configuration (stream `changes`). The provider takes no configuration of
/// its own.
fn paired_provider(
    bootstrap: &drasi_host_sdk::computation::PluginBootstrapFactory,
    query: ComponentId,
    source: impl Into<String>,
    config: &PostgresTransactionConfig,
    scope: drasi_plugin_sdk::Scope,
    owner: Arc<QuerySourceProgress>,
) -> Result<Arc<drasi_host_sdk::computation::PluginBootstrapProxy>> {
    use drasi_bootstrap_postgres as bootstrap_plugin;
    use drasi_host_sdk::computation::PluginSourceBootstrapProgress;
    let source = ComponentId::try_new(source.into())?;
    let (implementation, extra) = match bootstrap.metadata().implementation.name.as_ref() {
        bootstrap_plugin::POSTGRES_BOOTSTRAP => (
            "drasi/postgres-transactions",
            serde_json::json!({"coordinatedSnapshot": true}),
        ),
        bootstrap_plugin::POSTGRES_ROW_BOOTSTRAP => (
            "drasi.postgres/changes",
            serde_json::json!({"coordinatedSnapshot": true, "persistent": true}),
        ),
        other => anyhow::bail!("{other} is not a paired PostgreSQL bootstrap"),
    };
    let plugin = PluginLibrary::from_definition(drasi_source_postgres::plugin()?)?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == implementation)
        .context("paired PostgreSQL source factory")?;
    let progress = PluginSourceBootstrapProgress::Single(owner.clone());
    let coordinator =
        factory.create_source_bootstrap(source, flat(config, extra), scope.clone(), progress)?;
    bootstrap.create_paired_query_provider(
        query,
        serde_json::json!({}),
        scope,
        owner,
        coordinator,
        None,
    )
}

/// The fixture settings with managed slot ownership, as coordinated
/// snapshots require: the provider creates and hands over its own slot.
fn coordinated_config(config: &PostgresTransactionConfig) -> PostgresTransactionConfig {
    let mut config = config.clone();
    config.slot_ownership = drasi_source_postgres::SlotOwnership::Managed;
    config.slot_name = None;
    config.start_lsn = None;
    config
}

fn start_lsn(config: &PostgresTransactionConfig) -> String {
    config.start_lsn.clone().expect("fixture start position")
}

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}
fn limits(count: usize) -> SourceTransactionLimits {
    SourceTransactionLimits {
        max_changes: size(count),
        max_bytes: size(1 << 20),
        max_duration_ms: NonZeroU64::new(5000).expect("deadline"),
    }
}
fn lsn(value: &str) -> u64 {
    let (high, low) = value.split_once('/').expect("LSN");
    (u64::from_str_radix(high, 16).expect("high LSN") << 32)
        | u64::from_str_radix(low, 16).expect("low LSN")
}
fn progress() -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new("plugin-postgres", component_id(46)).expect("progress"))
}
/// The query plugin's `QueryConfig` authoring factory.
pub(crate) fn plugin_query_factory() -> Result<Arc<dyn ComponentFactory>> {
    PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?.query_factory()
}

/// A continuous query built from the query plugin's indexed query factory.
#[derive(Clone)]
pub(crate) struct PluginQuery {
    pub(crate) id: ComponentId,
    pub(crate) instance: String,
    pub(crate) graph: String,
    pub(crate) text: String,
    pub(crate) stream: String,
    pub(crate) capacity: usize,
    pub(crate) recovery: QueryRecoveryPolicy,
    pub(crate) transactions: Option<SourceTransactionLimits>,
    pub(crate) progress: Option<Arc<QuerySourceProgress>>,
    pub(crate) bootstrap: Option<Arc<dyn ComputationBootstrapProvider>>,
    /// Bootstrap from the graph: the source's paired provider, through the
    /// source, which also catches the query up when it returns.
    pub(crate) lane: bool,
}

impl PluginQuery {
    pub(crate) fn new(
        id: ComponentId,
        graph: &str,
        text: &str,
        stream: &str,
        capacity: usize,
    ) -> Self {
        Self {
            id,
            instance: graph.into(),
            graph: graph.into(),
            text: text.into(),
            stream: stream.into(),
            capacity,
            recovery: QueryRecoveryPolicy::Strict,
            transactions: None,
            progress: None,
            bootstrap: None,
            lane: false,
        }
    }

    /// The query component. As with the former in-process query, the
    /// settings are checked together when the query starts, so a recovery
    /// policy may wait for its bootstrap provider.
    pub(crate) fn create(self, provider: Arc<dyn ComputationIndexProvider>) -> Result<Query> {
        let (proxy, rejected) = match self.construct(&provider) {
            Ok(proxy) => (Some(proxy), None),
            Err(error) => (None, Some(error)),
        };
        Ok(Query {
            spec: self,
            provider,
            proxy,
            initialized: false,
            rejected,
        })
    }

    fn construct(
        &self,
        provider: &Arc<dyn ComputationIndexProvider>,
    ) -> Result<drasi_host_sdk::computation::PluginComponentProxy> {
        let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
        let factory = plugin
            .factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref() == "drasi.query/indexed"
            })
            .context("indexed query factory")?;
        let mut configuration = serde_json::json!({
            "query": self.text,
            "stream": self.stream,
            "outboxCapacity": self.capacity,
            "volatile": provider.is_volatile(),
            "bootstrap": self.bootstrap.is_some() || self.lane,
            "recovery": match self.recovery {
                QueryRecoveryPolicy::Strict => "strict",
                QueryRecoveryPolicy::AutoReset => "auto_reset",
            },
        });
        if let Some(limits) = &self.transactions {
            configuration["sourceTransactions"] = serde_json::json!({
                "maxChanges": limits.max_changes.get(),
                "maxBytes": limits.max_bytes.get(),
                "maxDurationMs": limits.max_duration_ms.get(),
            });
        }
        let mut query = factory.create_component_with_processing_owner(
            self.id.clone(),
            configuration,
            drasi_plugin_sdk::Scope {
                instance_id: self.instance.clone(),
                graph_id: self.graph.clone(),
                generation: 1,
            },
            provider.clone(),
            self.progress.clone(),
        )?;
        if let Some(bootstrap) = &self.bootstrap {
            query.bind_bootstrap_provider(Arc::new(
                drasi_host_sdk::computation::PluginBootstrapResource(bootstrap.clone()),
            ))?;
        }
        Ok(query)
    }
}

/// A query plugin component configured like the former in-process query:
/// its bootstrap provider and recovery scope are set before first use, and
/// starting it directly initializes it first. Other component operations
/// reach the plugin component itself.
pub(crate) struct Query {
    spec: PluginQuery,
    provider: Arc<dyn ComputationIndexProvider>,
    // Present except while a reconfiguration replaces it: a query's progress
    // owner accepts one writer at a time.
    proxy: Option<drasi_host_sdk::computation::PluginComponentProxy>,
    initialized: bool,
    // A rejected configuration or bootstrap binding, reported when the query
    // starts.
    rejected: Option<anyhow::Error>,
}

impl Query {
    fn reconfigure(mut self, change: impl FnOnce(&mut PluginQuery)) -> Result<Self> {
        anyhow::ensure!(!self.initialized, "configure the query before it is used");
        change(&mut self.spec);
        self.proxy = None;
        match self.spec.construct(&self.provider) {
            Ok(proxy) => {
                self.proxy = Some(proxy);
                self.rejected = None;
            }
            Err(error) => self.rejected = Some(error),
        }
        Ok(self)
    }

    /// Bind the query's bootstrap provider. As with the former in-process
    /// query, a provider the query rejects fails its start.
    pub(crate) fn with_bootstrap(
        mut self,
        bootstrap: Arc<dyn ComputationBootstrapProvider>,
    ) -> Self {
        let mut spec = self.spec.clone();
        spec.bootstrap = Some(bootstrap);
        self.proxy = None;
        match spec.construct(&self.provider) {
            Ok(proxy) => {
                self.spec = spec;
                self.proxy = Some(proxy);
                self.rejected = None;
            }
            Err(error) => {
                self.proxy = self.spec.construct(&self.provider).ok();
                self.rejected = Some(error);
            }
        }
        self
    }

    pub(crate) fn with_recovery_scope(self, instance: &str) -> Result<Self> {
        self.reconfigure(|spec| spec.instance = instance.into())
    }

    /// Bootstrap through the graph from the source's paired provider.
    pub(crate) fn with_lane(self) -> Result<Self> {
        self.reconfigure(|spec| spec.lane = true)
    }

    /// The plugin component for a graph, which initializes and starts it.
    pub(crate) fn into_component(self) -> drasi_host_sdk::computation::PluginComponentProxy {
        self.proxy.expect("configured query")
    }

    pub(crate) async fn start(&mut self, context: &StartContext) -> Result<()> {
        if let Some(error) = self.rejected.take() {
            return Err(error);
        }
        if !self.initialized {
            std::ops::DerefMut::deref_mut(self)
                .initialize(&lifecycle_ctx::initialize())
                .await?;
            self.initialized = true;
        }
        std::ops::DerefMut::deref_mut(self).start(context).await
    }

    /// Stop the query; a query that never initialized has nothing to stop.
    pub(crate) async fn stop(&mut self, context: &StopContext) -> Result<()> {
        if !self.initialized {
            return Ok(());
        }
        std::ops::DerefMut::deref_mut(self).stop(context).await
    }

    /// The query's current results.
    pub(crate) fn results(&self) -> QueryResults {
        QueryResults(
            std::ops::Deref::deref(self)
                .query_api()
                .and_then(|api| api.recovery_reader())
                .expect("query recovery reader"),
        )
    }
}

impl std::ops::Deref for Query {
    type Target = drasi_host_sdk::computation::PluginComponentProxy;

    fn deref(&self) -> &Self::Target {
        self.proxy.as_ref().expect("configured query")
    }
}

impl std::ops::DerefMut for Query {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.proxy.as_mut().expect("configured query")
    }
}

/// A query's results, read through its recovery reader.
#[derive(Clone)]
pub(crate) struct QueryResults(Arc<dyn drasi_contracts::QueryRecoveryReader>);

impl QueryResults {
    /// The committed results; empty before the query publishes. The read runs
    /// on its own thread so synchronous assertions can use it.
    pub(crate) fn snapshot(&self) -> Result<drasi_contracts::QueryResultSnapshot> {
        let reader = self.0.clone();
        let view = std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?
                        .block_on(reader.recovery_view(None))
                        .map_err(anyhow::Error::from)
                })
                .join()
                .map_err(|_| anyhow::anyhow!("query result read panicked"))?
        });
        match view {
            Ok(view) => Ok(view.snapshot),
            Err(error)
                if matches!(
                    error.downcast_ref::<drasi_contracts::OutputReadError>(),
                    Some(drasi_contracts::OutputReadError::NotReady(_))
                ) =>
            {
                Ok(drasi_contracts::QueryResultSnapshot {
                    projector: ResultNodeProjector::try_new("unpublished", None)?,
                    as_of_sequence: 0,
                    generation: 0,
                    rows: Default::default(),
                })
            }
            Err(error) => Err(error),
        }
    }
}

fn rocksdb(path: &Path) -> Result<Arc<dyn ComputationIndexProvider>> {
    Ok(Arc::new(RocksDbComputationProvider::new(
        path,
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
        ),
    )))
}

fn person_query(progress: &Arc<QuerySourceProgress>, recovery: QueryRecoveryPolicy) -> PluginQuery {
    PluginQuery {
        recovery,
        transactions: Some(limits(16)),
        progress: Some(progress.clone()),
        ..PluginQuery::new(
            component_id(46),
            progress.graph_id(),
            "MATCH (n:person) RETURN n.id AS id, n.name AS name",
            "results",
            16,
        )
    }
}

async fn query(path: &Path, progress: Arc<QuerySourceProgress>) -> Result<Query> {
    query_with_recovery(path, progress, QueryRecoveryPolicy::Strict).await
}

async fn query_with_recovery(
    path: &Path,
    progress: Arc<QuerySourceProgress>,
    recovery: QueryRecoveryPolicy,
) -> Result<Query> {
    person_query(&progress, recovery).create(rocksdb(path)?)
}
fn source(
    config: PostgresTransactionConfig,
    progress: Arc<QuerySourceProgress>,
) -> Result<PostgresTransactionSource> {
    PostgresTransactionSource::new(
        component_id(77),
        StreamId::try_new("changes")?,
        config,
        progress,
    )
}
async fn next(source: &mut PostgresTransactionSource) -> Result<OutputEnvelope> {
    tokio::time::timeout(Duration::from_secs(8), source.next())
        .await??
        .context("source exhausted")
}
async fn apply(query: &mut Query, output: OutputEnvelope) -> Result<Vec<OutputEnvelope>> {
    let results = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: output.envelope,
        })
        .await?;
    query.delivery_completed(&results).await?;
    Ok(results)
}
fn rows(query: &Query) -> Vec<serde_json::Value> {
    let mut rows = query
        .results()
        .snapshot()
        .expect("result snapshot")
        .rows
        .values()
        .map(|record| {
            let row = QueryChangeCodec::decode_row(record).expect("result row");
            QueryChangeCodec::row_values_to_json(&row.values)
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|row| row.to_string());
    rows
}
fn committed(progress: &QuerySourceProgress) -> u64 {
    progress.snapshot().checkpoints[&SourceProgressKey::Source(component_id(77).clone())].sequence
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_whole_commits_hide_intermediate_rows_and_handle_key_changes() -> Result<()> {
    let database = Database::new().await?;
    let path = tempfile::tempdir()?;
    let progress = progress();
    let mut query = query(path.path(), progress.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut source = source(database.config.clone(), progress.clone())?;
    source.start(&lifecycle_ctx::start()).await?;
    database
        .client()
        .batch_execute(
            "BEGIN; INSERT INTO person VALUES (1, 'first');
         UPDATE person SET name = 'middle' WHERE id = 1;
         UPDATE person SET name = 'final' WHERE id = 1;
         INSERT INTO person VALUES (2, 'temporary'); DELETE FROM person WHERE id = 2; COMMIT;",
        )
        .await?;
    let group = next(&mut source).await?;
    assert_eq!(
        SourceTransactionCodec::decode(&group.envelope, limits(16))?
            .into_changes()
            .len(),
        5
    );
    assert_eq!(database.feedback().await?, start_lsn(&database.config));
    assert!(rows(&query).is_empty());
    let output = apply(&mut query, group).await?;
    assert_eq!(output.len(), 1);
    assert_eq!(output[0].envelope.changes().operations().len(), 1);
    assert_eq!(
        rows(&query),
        vec![serde_json::json!({"id":1, "name":"final"})]
    );
    database.wait_feedback(committed(&progress)).await?;
    database.client().batch_execute(
        "BEGIN; UPDATE person SET id = 3 WHERE id = 1; UPDATE person SET name = 'renamed' WHERE id = 3; COMMIT;"
    ).await?;
    let group = next(&mut source).await?;
    assert_eq!(
        SourceTransactionCodec::decode(&group.envelope, limits(16))?
            .into_changes()
            .len(),
        3
    );
    apply(&mut query, group).await?;
    assert_eq!(
        rows(&query),
        vec![serde_json::json!({"id":3, "name":"renamed"})]
    );
    database
        .client()
        .batch_execute("DELETE FROM person WHERE id = 3")
        .await?;
    let group = next(&mut source).await?;
    apply(&mut query, group).await?;
    assert!(rows(&query).is_empty());
    database.wait_feedback(committed(&progress)).await?;
    source.stop(&lifecycle_ctx::stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_rejected_group_is_not_acknowledged_and_higher_limit_replays_it_whole(
) -> Result<()> {
    let database = Database::new().await?;
    let path = tempfile::tempdir()?;
    {
        let progress = progress();
        let mut query = query(path.path(), progress.clone()).await?;
        query.start(&lifecycle_ctx::start()).await?;
        let mut config = database.config.clone();
        config.max_transaction_changes = size(1);
        let mut source = source(config, progress.clone())?;
        source.start(&lifecycle_ctx::start()).await?;
        database
            .client()
            .batch_execute("INSERT INTO person VALUES (1, 'initial')")
            .await?;
        let group = next(&mut source).await?;
        apply(&mut query, group).await?;
        let before = committed(&progress);
        database.wait_feedback(before).await?;
        database
            .client()
            .batch_execute(
                "BEGIN; UPDATE person SET name = 'final' WHERE id = 1;
             INSERT INTO person VALUES (2, 'second'); COMMIT;",
            )
            .await?;
        let error = next(&mut source).await.unwrap_err();
        assert!(matches!(
            error.downcast_ref::<SourceTransactionError>(),
            Some(SourceTransactionError::Limit { .. })
        ));
        assert_eq!(committed(&progress), before);
        assert_eq!(lsn(&database.feedback().await?), before);
        assert_eq!(
            rows(&query),
            vec![serde_json::json!({"id":1, "name":"initial"})]
        );
        source.stop(&lifecycle_ctx::stop()).await?;
        query.stop(&lifecycle_ctx::stop()).await?;
    }
    {
        let progress = progress();
        let mut query = query(path.path(), progress.clone()).await?;
        query.start(&lifecycle_ctx::start()).await?;
        let mut source = source(database.config.clone(), progress.clone())?;
        source.start(&lifecycle_ctx::start()).await?;
        let group = next(&mut source).await?;
        assert_eq!(
            SourceTransactionCodec::decode(&group.envelope, limits(16))?
                .into_changes()
                .len(),
            2
        );
        let duplicate = group.clone();
        apply(&mut query, group).await?;
        assert!(apply(&mut query, duplicate).await?.is_empty());
        assert_eq!(
            rows(&query),
            vec![
                serde_json::json!({"id":1, "name":"final"}),
                serde_json::json!({"id":2, "name":"second"}),
            ]
        );
        database.wait_feedback(committed(&progress)).await?;
        source.stop(&lifecycle_ctx::stop()).await?;
        query.stop(&lifecycle_ctx::stop()).await?;
    }
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_heartbeats_survive_backpressure_and_same_source_restart_replays_uncommitted_work(
) -> Result<()> {
    let database = Database::new().await?;
    let path = tempfile::tempdir()?;
    let progress = progress();
    let mut query = query(path.path(), progress.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut source = source(database.config.clone(), progress.clone())?;
    source.start(&lifecycle_ctx::start()).await?;
    for id in 1..=4 {
        database
            .client()
            .execute("INSERT INTO person VALUES ($1, 'row')", &[&id])
            .await?;
    }
    // Longer than the server's 1500 ms sender timeout, with the bounded output full.
    tokio::time::sleep(Duration::from_millis(2400)).await;
    let active: bool = database
        .client()
        .query_one(
            "SELECT active FROM pg_replication_slots WHERE slot_name = 'live_slot'",
            &[],
        )
        .await?
        .get(0);
    assert!(active, "feedback stopped under output backpressure");
    assert_eq!(database.feedback().await?, start_lsn(&database.config));
    let first = next(&mut source).await?;
    apply(&mut query, first).await?;
    database.wait_feedback(committed(&progress)).await?;
    for expected in 2..=4 {
        let original = next(&mut source).await?;
        let original_sequence = original.envelope.system().sequence();
        let original_position = original.envelope.system().source_position().cloned();
        {
            let stopping = source.stop(lifecycle_ctx::held(lifecycle_ctx::stop()));
            tokio::pin!(stopping);
            assert!(
                futures::poll!(&mut stopping).is_pending(),
                "real worker join must remain owned"
            );
        }
        assert!(source
            .start(&lifecycle_ctx::start())
            .await
            .unwrap_err()
            .to_string()
            .contains("cleanup"));
        source.stop(&lifecycle_ctx::stop()).await?;
        source.start(&lifecycle_ctx::start()).await?;
        let replay = next(&mut source).await?;
        assert!(replay.envelope.system().sequence() > original_sequence);
        assert_eq!(
            replay.envelope.system().source_position().cloned(),
            original_position
        );
        apply(&mut query, replay).await?;
        assert_eq!(rows(&query).len(), expected);
        database.wait_feedback(committed(&progress)).await?;
    }
    source.stop(&lifecycle_ctx::stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_tls_requirement_and_unavailable_cursor_fail_before_publication() -> Result<()> {
    let database = Database::new().await?;
    let path = tempfile::tempdir()?;
    let progress = progress();
    let mut query = query(path.path(), progress.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut config = database.config.clone();
    config.ssl_mode = SslMode::Require;
    let mut source_tls = source(config, progress.clone())?;
    let error = source_tls.start(&lifecycle_ctx::start()).await.unwrap_err();
    assert!(error.to_string().contains("refused required TLS"));
    assert!(source_tls
        .start(&lifecycle_ctx::start())
        .await
        .unwrap_err()
        .to_string()
        .contains("cleanup"));
    source_tls.stop(&lifecycle_ctx::stop()).await?;
    let mut config = database.config.clone();
    config.start_lsn = Some("0/1".into());
    let mut source_gap = source(config, progress)?;
    assert!(source_gap
        .start(&lifecycle_ctx::start())
        .await
        .unwrap_err()
        .to_string()
        .contains("no longer available"));
    source_gap.stop(&lifecycle_ctx::stop()).await?;
    database
        .client()
        .batch_execute("ALTER SYSTEM SET max_slot_wal_keep_size = '64MB';")
        .await?;
    database
        .client()
        .query_one("SELECT pg_reload_conf()", &[])
        .await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let setting: String = database
                .client()
                .query_one("SHOW max_slot_wal_keep_size", &[])
                .await?
                .get(0);
            if setting == "64MB" {
                return Result::<()>::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    // Decision D-8: a finite retention limit is allowed (with a warning);
    // an invalidated slot is detected as PositionUnavailable instead.
    let mut finite_retention = source(
        database.config.clone(),
        source_gap.recovery_progress().unwrap(),
    )?;
    finite_retention.start(&lifecycle_ctx::start()).await?;
    finite_retention.stop(&lifecycle_ctx::stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}

fn endpoint(id: &ComponentId, port: &str) -> Endpoint {
    Endpoint::new(id.clone(), PortId::try_new(port).expect("port"))
}

/// The bootstrap plugin's paired provider node for a coordinated source,
/// and its edge to `source`'s bootstrap input: the source's coordinator
/// opens each subscriber's provider, so a returning subscriber catches up
/// through it.
fn paired_node(
    implementation: &str,
    source: &ComponentId,
) -> Result<(
    ComponentSpecification,
    Arc<drasi_host_sdk::computation::PluginBootstrapNodeFactory>,
    EdgeDefinition,
)> {
    let bootstrap = PluginLibrary::from_definition(drasi_bootstrap_postgres::plugin()?)?;
    let factory = bootstrap
        .bootstrap_factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == implementation)
        .context("paired bootstrap factory")?
        .clone();
    let node = Arc::new(drasi_host_sdk::computation::PluginBootstrapNodeFactory::new(factory));
    let specification = node.specification_from_config(component_id(78), serde_json::json!({}))?;
    Ok((
        specification,
        node,
        EdgeDefinition::new(
            endpoint(&component_id(78), "snapshot"),
            endpoint(source, "bootstrap"),
        ),
    ))
}

struct Settings(serde_json::Value);

#[async_trait::async_trait]
impl ConfigurationResolver for Settings {
    fn validate_reference(&self, key: &str) -> Result<()> {
        anyhow::ensure!(key == "postgres", "unknown settings reference");
        Ok(())
    }
    async fn resolve(&self, key: &str) -> Result<serde_json::Value> {
        self.validate_reference(key)?;
        Ok(self.0.clone())
    }
}

/// Factory-created sources, with and without a coordinated snapshot,
/// deliver whole groups to a durable query that subscribes through their
/// paired provider node. A direct source has no coordinator to catch that
/// query up when it returns, so the graph refuses the query at bind.
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_direct_and_factory_sources_deliver_whole_groups_through_actual_graph_pipes(
) -> Result<()> {
    for (factory_created, coordinated_snapshot) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let database = Database::new().await?;
        let path = tempfile::tempdir()?;
        let progress = progress();
        let settings_value = if coordinated_snapshot {
            coordinated_config(&database.config)
        } else {
            database.config.clone()
        };
        let mut query = query(path.path(), progress.clone()).await?;
        // The direct source is the plugin's implementation bound in process;
        // the factory-created source comes from the shipped plugin factory
        // and its flat configuration, paired with the bootstrap plugin's
        // provider opened by that factory's own coordinator.
        // A factory-created source declares catch-up in either mode, so its
        // durable query subscribes through the paired provider node; without
        // a coordinated snapshot that provider starts it with the live stream.
        // A direct source has no coordinator, so it cannot catch a returning
        // durable query up: the graph refuses that query at bind, alone.
        let direct = if factory_created {
            query = query.with_lane()?;
            None
        } else if coordinated_snapshot {
            let (source, bootstrap) = PostgresTransactionSource::coordinated(
                component_id(77),
                StreamId::try_new("changes")?,
                settings_value.clone(),
                progress.clone(),
            )?;
            query = query.with_bootstrap(bootstrap);
            Some(source.with_port_view()?)
        } else {
            Some(source(settings_value.clone(), progress.clone())?.with_port_view()?)
        };
        let (sink, mut received) = drasi_lib::application::ApplicationReaction::channel(
            component_id(101).clone(),
            QueryChangeCodec::schema().descriptor().clone(),
            size(1),
        )?;
        let graph = ComputationGraph::builder("plugin-postgres")
            .transformer(
                drasi_lib::computation::v1::ComponentName::try_new("query")
                    .expect("query component name"),
                Box::new(query.into_component()),
            )
            .sink(
                drasi_lib::computation::v1::ComponentName::try_new("sink")
                    .expect("sink component name"),
                Box::new(sink),
            );
        let graph = if let Some(source) = direct {
            graph.source(
                drasi_lib::computation::v1::ComponentName::try_new("source")
                    .expect("source component name"),
                Box::new(source),
            )
        } else {
            let plugin = PluginLibrary::from_definition(drasi_source_postgres::plugin()?)?;
            let factory = plugin
                .factories()
                .iter()
                .find(|factory| {
                    factory.metadata().implementation.name.as_ref()
                        == drasi_source_postgres::POSTGRES_SOURCE
                })
                .context("shipped transaction source factory")?
                .clone();
            let resource = ResourceId::try_new("progress")?;
            let settings = ResourceId::try_new("settings")?;
            let specification = ComponentSpecification {
                descriptor: factory.metadata().descriptor(component_id(77))?,
                role: ComponentRole::Source,
                completion: None,
                implementation: factory.descriptor().implementation.clone(),
                configuration_version: 1,
                configuration: BTreeMap::from([
                    (
                        Arc::from("stream"),
                        ConfigurationValue::Literal("changes".into()),
                    ),
                    (
                        Arc::from("coordinatedSnapshot"),
                        ConfigurationValue::Literal(coordinated_snapshot.into()),
                    ),
                ])
                .into_iter()
                .chain(
                    settings_fields(&settings_value, &settings)
                        .into_iter()
                        .map(|(key, value)| (Arc::from(key), value)),
                )
                .collect(),
                // The source's progress is its own port view.
                dependencies: BTreeMap::new(),
            };
            let mut invalid = specification.clone();
            let schema = GraphChangeCodec::schema();
            invalid.descriptor = ComponentDescriptor::try_new(
                component_id(77),
                vec![PortDescriptor::new(
                    PortId::try_new("out")?,
                    PortDirection::Output,
                    SchemaDescriptor::try_new(
                        SchemaId::try_new("not-graph-change")?,
                        schema.descriptor().version(),
                        schema.descriptor().encoding(),
                        schema.descriptor().definition().clone(),
                    )?,
                    PipeRequirements::default(),
                )],
            )?;
            assert!(factory.validate(&invalid).is_err());
            factory.validate(&specification)?;
            let graph = graph
                .declare_resource(ResourceSpecification {
                    id: settings.clone(),
                    role: ResourceRole::SecretStore,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from("settings"),
                })?
                .provide_resource(
                    settings,
                    ResourceHandle::new(
                        ResourceRole::SecretStore,
                        Arc::new(ConfigurationResolverResource(Arc::new(Settings(
                            serde_json::json!(settings_value.password),
                        )))),
                    ),
                )?
                .declare_resource(ResourceSpecification {
                    id: resource.clone(),
                    role: ResourceRole::Checkpoint,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from("progress"),
                })?
                .provide_resource(
                    resource,
                    // The query's indexes are persistent.
                    ResourceHandle::new(
                        ResourceRole::Checkpoint,
                        Arc::new(QuerySourceProgressResource(progress.clone())),
                    )
                    .with_capabilities(ResourceCapabilities::DURABLE),
                )?
                .component(
                    drasi_lib::computation::v1::ComponentName::try_new("source")
                        .expect("source component name"),
                    specification,
                    factory,
                );
            let (specification, node, edge) = paired_node(
                drasi_bootstrap_postgres::POSTGRES_BOOTSTRAP,
                &component_id(77),
            )?;
            graph
                .component(
                    drasi_lib::computation::v1::ComponentName::try_new("provider")
                        .expect("provider component name"),
                    specification,
                    node,
                )
                .connect(edge, Box::new(BoundedPipeConfig { capacity: 8 }))
        };
        let mut graph = graph
            .bind_stream(
                endpoint(
                    &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                        .expect("fixture UUID"),
                    "out",
                ),
                StreamId::try_new("changes")?,
            )
            .bind_stream(
                endpoint(
                    &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                        .expect("fixture UUID"),
                    "out",
                ),
                StreamId::try_new("results")?,
            )
            .connect(
                EdgeDefinition::new(
                    endpoint(
                        &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                            .expect("fixture UUID"),
                        "out",
                    ),
                    endpoint(
                        &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                            .expect("fixture UUID"),
                        "in",
                    ),
                ),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .connect(
                EdgeDefinition::new(
                    endpoint(
                        &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                            .expect("fixture UUID"),
                        "out",
                    ),
                    endpoint(
                        &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                            .expect("fixture UUID"),
                        "in",
                    ),
                ),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .build()?;
        let run = graph.run()?;
        let control = run.control();
        let (run_result, result) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(run, async {
                let exercise = async {
                    let report = control.start_components(GraphRevision(1), GraphSelection::All).await?;
                    let failures = control.observed().components.iter().filter_map(|(id, node)| node.failure.clone().map(|failure| (id.clone(), failure))).collect::<Vec<_>>();
                    if !factory_created {
                        let [(refused, failure)] = failures.as_slice() else {
                            anyhow::bail!("only the query is refused: {failures:?}");
                        };
                        anyhow::ensure!(
                            *refused == component_id(46) && matches!(
                                failure.cause.underlying(),
                                GraphError::Incompatible { source: drasi_contracts::Incompatibility::CatchUpUnavailable, .. }
                            ),
                            "the direct source's durable query is refused at bind: {failures:?}"
                        );
                        return Ok(());
                    }
                    anyhow::ensure!(
                        report.summary == OperationSummary::Completed,
                        "graph startup ({coordinated_snapshot}): {report:?}: {failures:?}"
                    );
                    database.client().batch_execute(
                        "BEGIN; INSERT INTO person VALUES (1, 'first'); UPDATE person SET name = 'last'; COMMIT;"
                    ).await?;
                    let output = received.recv().await.context("application sink closed")?;
                    let [ChangeOperation::Added { after, .. }] = output.envelope.changes().operations() else {
                        anyhow::bail!("expected only one final row");
                    };
                    let row = QueryChangeCodec::decode_row(after)?;
                    assert_eq!(QueryChangeCodec::row_values_to_json(&row.values), serde_json::json!({"id":1,"name":"last"}));
                    let slot = if coordinated_snapshot { snapshot::managed_slot(&database).await? } else { "live_slot".into() };
                    database.wait_slot_feedback(&slot, committed(&progress)).await?;
                    let report = control.stop_components(GraphRevision(1), GraphSelection::All).await?;
                    anyhow::ensure!(report.summary == OperationSummary::Completed, "graph stop: {report:?}");
                    Result::<()>::Ok(())
                }.await;
                control.cancel();
                exercise
            })
        }).await?;
        result?;
        assert!(matches!(run_result, Err(GraphError::Cancelled)));
        graph.shutdown().await?;
        database.shutdown().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_process_exit_helper() -> Result<()> {
    let Ok(mode) = std::env::var("DRASI_PG_TRANSACTION_CRASH") else {
        return Ok(());
    };
    anyhow::ensure!(mode == "before" || mode == "after", "invalid crash point");
    let config: PostgresTransactionConfig =
        serde_json::from_str(&std::env::var("DRASI_PG_TRANSACTION_CONFIG")?)?;
    let path = std::env::var("DRASI_PG_TRANSACTION_PATH")?;
    let progress = progress();
    let mut query = query(Path::new(&path), progress.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut source = source(config, progress)?;
    source.start(&lifecycle_ctx::start()).await?;
    let group = next(&mut source).await?;
    if mode == "after" {
        apply(&mut query, group).await?;
    }
    // Exit without stopping the source or the query.
    std::process::exit(82)
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_abrupt_process_exit_before_and_after_query_commit_recovers_without_partial_rows(
) -> Result<()> {
    for point in ["before", "after"] {
        let database = Database::new().await?;
        let path = tempfile::tempdir()?;
        database.client().batch_execute(
            "BEGIN; INSERT INTO person VALUES (1, 'first'); UPDATE person SET name = 'last'; COMMIT;"
        ).await?;
        let output = tokio::time::timeout(
            Duration::from_secs(20),
            tokio::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "postgres_process_exit_helper",
                    "--ignored",
                    "--nocapture",
                ])
                .env("DRASI_PG_TRANSACTION_CRASH", point)
                .env(
                    "DRASI_PG_TRANSACTION_CONFIG",
                    serde_json::to_string(&database.config)?,
                )
                .env("DRASI_PG_TRANSACTION_PATH", path.path())
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        anyhow::ensure!(
            output.status.code() == Some(82),
            "crash helper failed: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let active: bool = database
                    .client()
                    .query_one(
                        "SELECT active FROM pg_replication_slots WHERE slot_name = 'live_slot'",
                        &[],
                    )
                    .await?
                    .get(0);
                if !active {
                    return Result::<()>::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        // The slot never confirms a position the query did not commit. The
        // query plugin commits on its own threads, so once the group committed
        // the source may confirm it before the process exits.
        let feedback = database.feedback().await?;
        if point == "before" {
            assert_eq!(feedback, start_lsn(&database.config));
        }
        let progress = progress();
        let mut query = query(path.path(), progress.clone()).await?;
        query.start(&lifecycle_ctx::start()).await?;
        if point == "after" {
            assert!(
                lsn(&feedback) <= committed(&progress),
                "the slot confirmed {feedback} past the committed group"
            );
        }
        assert_eq!(rows(&query).len(), usize::from(point == "after"));
        let mut source = source(database.config.clone(), progress.clone())?;
        source.start(&lifecycle_ctx::start()).await?;
        if point == "before" {
            let replay = next(&mut source).await?;
            apply(&mut query, replay).await?;
        }
        assert_eq!(
            rows(&query),
            vec![serde_json::json!({"id":1,"name":"last"})]
        );
        database
            .client()
            .batch_execute("INSERT INTO person VALUES (2, 'next')")
            .await?;
        let next_group = next(&mut source).await?;
        let changes =
            SourceTransactionCodec::decode(&next_group.envelope, limits(16))?.into_changes();
        assert_eq!(
            changes.len(),
            1,
            "already committed group was not suppressed on restart"
        );
        apply(&mut query, next_group).await?;
        assert_eq!(rows(&query).len(), 2);
        database.wait_feedback(committed(&progress)).await?;
        source.stop(&lifecycle_ctx::stop()).await?;
        query.stop(&lifecycle_ctx::stop()).await?;
        database.shutdown().await?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) mod lifecycle_ctx {
    use drasi_lib::computation::v1::{
        ApplyContext, CancellationToken, DisposeContext, DisposeReason, InitializeContext,
        OperationScope, PauseContext, ResumeContext, StartContext, StateIntent, StopContext,
        StopMode, UpdateBoundary,
    };

    /// Keeps a context alive for futures that outlive the calling statement.
    pub(crate) fn held<T>(value: T) -> &'static T {
        Box::leak(Box::new(value))
    }
    pub(crate) fn plugin_start() -> drasi_plugin_sdk::lifecycle::StartContext {
        drasi_plugin_sdk::lifecycle::StartContext::new(scope(), None)
    }
    pub(crate) fn plugin_stop() -> drasi_plugin_sdk::lifecycle::StopContext {
        drasi_plugin_sdk::lifecycle::StopContext::new(scope(), StopMode::Drain)
    }
    pub(crate) fn scope() -> OperationScope {
        OperationScope::new("test", "component", 1, None, CancellationToken::new())
    }
    pub(crate) fn initialize() -> InitializeContext {
        InitializeContext::new(scope())
    }
    pub(crate) fn start() -> StartContext {
        StartContext::new(scope())
    }
    pub(crate) fn pause() -> PauseContext {
        PauseContext::new(scope())
    }
    pub(crate) fn resume() -> ResumeContext {
        ResumeContext::new(scope())
    }
    pub(crate) fn stop() -> StopContext {
        StopContext::new(scope(), StopMode::Drain)
    }
    pub(crate) fn dispose() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Shutdown, StateIntent::Preserve, 1)
            .expect("valid dispose context")
    }
    pub(crate) fn erase() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1)
            .expect("valid dispose context")
    }
    pub(crate) fn apply(boundary: UpdateBoundary) -> ApplyContext {
        ApplyContext::new(scope(), boundary)
    }
}
