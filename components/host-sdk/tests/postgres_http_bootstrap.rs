// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Run with `--ignored` after building the matching PostgreSQL and HTTP
//! libraries. Podman creates a fresh database; no installed/demo database or
//! slot is used.

use anyhow::{Context, Result};
use async_trait::async_trait;
use axum::{routing::get, Json, Router};
use drasi_core::computation::{ComputationIndexProvider, InMemoryComputationProvider};
use drasi_host_sdk::computation::{self, PluginBootstrapNodeFactory, PluginLibrary};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::{computation::v1::*, DrasiLib};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::Write,
    net::TcpListener as StdListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{oneshot, Notify, Semaphore},
};

const INSTANCE: &str = "postgres-http-composition";
const TIMEOUT: Duration = Duration::from_secs(30);

/// Component IDs are UUIDs; each fixture name has a fixed one.
fn id(value: &str) -> ComponentId {
    let number = match value {
        "joined" => 1,
        "joined-results" => 2,
        "price-feed" => 3,
        "stocks" => 4,
        "snapshot" => 5,
        "positions" => 6,
        "positions-results" => 7,
        "price-snapshot" => 8,
        other => panic!("missing fixture component ID for {other}"),
    };
    ComponentId::try_new(format!("00000000-0000-0000-0000-{number:012x}")).expect("test ID")
}
fn resource(value: &str) -> ResourceId {
    ResourceId::try_new(value).expect("test resource")
}
fn stream(value: &str) -> StreamId {
    StreamId::try_new(format!("{value}/out")).expect("test stream")
}
fn endpoint(value: &str, port: &str) -> Endpoint {
    Endpoint::new(id(value), PortId::try_new(port).expect("test port"))
}
struct Database {
    container: String,
    port: u16,
}
impl Database {
    fn new() -> Result<Self> {
        let output = Command::new("podman")
            .args([
                "run",
                "--detach",
                "--publish",
                "127.0.0.1::5432",
                "--tmpfs",
                "/var/lib/postgresql/data:rw",
                "--env",
                "POSTGRES_PASSWORD=isolated-composition-test",
                "--label",
                "drasi.qualification=postgres-http-composition",
                "--name",
                &format!("s6pg-http-{}", uuid::Uuid::new_v4().simple()),
                "postgres:16-alpine",
                "-c",
                "wal_level=logical",
                "-c",
                "max_replication_slots=16",
                "-c",
                "max_wal_senders=16",
            ])
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "Podman startup: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let container = String::from_utf8(output.stdout)?.trim().to_owned();
        anyhow::ensure!(
            container.len() == 64 && container.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid owned container ID"
        );
        let mut database = Self { container, port: 0 };
        let output = Command::new("podman")
            .args(["port", &database.container, "5432/tcp"])
            .output()?;
        anyhow::ensure!(output.status.success(), "Podman port lookup failed");
        let address = String::from_utf8(output.stdout)?;
        database.port = address
            .trim()
            .strip_prefix("127.0.0.1:")
            .context("loopback port")?
            .parse()?;
        Ok(database)
    }
    async fn wait_ready(&self) -> Result<()> {
        tokio::time::timeout(TIMEOUT, async {
            while !Command::new("podman")
                .args([
                    "exec",
                    &self.container,
                    "pg_isready",
                    "-h",
                    "127.0.0.1",
                    "-U",
                    "postgres",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()?
                .success()
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Result::<()>::Ok(())
        })
        .await?
    }

    fn sql(&self, sql: &str) -> Result<String> {
        let mut child = Command::new("podman")
            .args([
                "exec",
                "-i",
                &self.container,
                "psql",
                "-X",
                "-qAt",
                "-v",
                "ON_ERROR_STOP=1",
                "-U",
                "postgres",
                "-h",
                "127.0.0.1",
                "-d",
                "postgres",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("SQL input")?
            .write_all(sql.as_bytes())?;
        let output = child.wait_with_output()?;
        anyhow::ensure!(
            output.status.success(),
            "isolated SQL: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }
    fn settings(&self) -> Value {
        json!({
            "host":"127.0.0.1","port":self.port,"database":"postgres",
            "user":"postgres","password":"isolated-composition-test","sslMode":"disable",
            "tables":["stocks"],"slotOwnership":"external","slotName":"composition",
            "publication":"composition",
            "tableKeys":[{"table":"stocks","keyColumns":["id"]}],
            "startLsn":"0/0","maxTransactionChanges":64,"maxTransactionBytes":1048576,
            "maxTransactionDurationMs":10000,"maxProtocolBytes":1048576,"ioTimeoutMs":10000,
            "feedbackIntervalMs":100,
        })
    }
    /// The settings of a coordinated source: a managed slot, created by its
    /// first snapshot.
    fn coordinated(&self, fields: Value) -> Value {
        let mut settings = self.flat(fields);
        let object = settings.as_object_mut().expect("settings object");
        object.insert("slotOwnership".into(), json!("managed"));
        object.remove("slotName");
        object.remove("startLsn");
        settings
    }
    /// The flat settings merged into `fields`.
    fn flat(&self, fields: Value) -> Value {
        let mut settings = self.settings();
        for (key, value) in fields.as_object().expect("fields object") {
            settings[key] = value.clone();
        }
        settings
    }
    fn remove(&mut self) -> Result<()> {
        if self.container.is_empty() {
            return Ok(());
        }
        let output = Command::new("podman")
            .args(["rm", "--force", &self.container])
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "owned database cleanup: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        self.container.clear();
        Ok(())
    }
}
impl Drop for Database {
    fn drop(&mut self) {
        if let Err(error) = self.remove() {
            eprintln!("owned PostgreSQL cleanup failed: {error:#}");
        }
    }
}

struct Settings(Value);
#[async_trait]
impl ConfigurationResolver for Settings {
    fn validate_reference(&self, key: &str) -> Result<()> {
        anyhow::ensure!(key == "postgres", "unknown test settings");
        Ok(())
    }
    async fn resolve(&self, key: &str) -> Result<Value> {
        self.validate_reference(key)?;
        Ok(self.0.clone())
    }
}

fn load_plugin(name: &str) -> Result<Arc<PluginLibrary>> {
    let directory = match std::env::var_os("DRASI_PLUGIN_DIR") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()?
            .parent()
            .context("test executable directory")?
            .parent()
            .context("library directory")?
            .join("plugins"),
    };
    computation::load(directory.join(format!(
        "{}drasi_{name}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX,
    )))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and the rebuilt PostgreSQL bootstrap library"]
async fn standalone_postgres_reads_pin_rows_without_replication_or_a_subscriber() -> Result<()> {
    // No live driver or progress owner: the only way to read this port is
    // through its explicitly attached PostgreSQL provider.
    struct TablePort(ComponentDescriptor);
    #[async_trait]
    impl ComputationComponent for TablePort {
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.0
        }
        fn description(&self) -> ComponentDescription {
            ComponentDescription::undeclared().with_bootstrap_ports(
                &self.0,
                BootstrapInputDescription::SOURCE_RELAY,
                BootstrapOutputDescription::RELAYED,
            )
        }
        drasi_lib::passive_component_lifecycle!();
    }
    #[async_trait]
    impl EnvelopeSource for TablePort {
        async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
            std::future::pending().await
        }
    }
    async fn values(mut read: CurrentStateRead) -> Result<BTreeMap<i64, i64>> {
        use drasi_core::models::{ElementValue, SourceChange};
        assert!(read.cursor().is_none());
        let mut rows = BTreeMap::new();
        while let Some(batch) = read.next_batch().await? {
            for change in GraphChangeCodec::decode_changes(&batch)? {
                let SourceChange::Insert { element } = change else {
                    anyhow::bail!("expected a plain row addition");
                };
                assert_eq!(
                    element.get_reference().namespace.as_ref(),
                    id("stocks").as_str()
                );
                let properties = element.get_properties();
                let (Some(ElementValue::Integer(key)), Some(ElementValue::Integer(value))) =
                    (properties.get("id"), properties.get("value"))
                else {
                    anyhow::bail!("expected integer PostgreSQL columns");
                };
                assert!(rows.insert(*key, *value).is_none(), "duplicate row {key}");
            }
        }
        Ok(rows)
    }

    let mut database = Database::new()?;
    database.wait_ready().await?;
    let password = uuid::Uuid::new_v4().simple().to_string();
    database.sql(&format!(
        "CREATE TABLE stocks(id integer PRIMARY KEY, value integer NOT NULL);
         CREATE ROLE snapshot_reader LOGIN NOSUPERUSER NOREPLICATION PASSWORD '{password}';
         GRANT SELECT ON stocks TO snapshot_reader;
         ALTER ROLE snapshot_reader SET default_transaction_read_only = on;"
    ))?;
    for dynamic in [false, true] {
        database.sql(
            "TRUNCATE stocks; INSERT INTO stocks SELECT n, 10*n FROM generate_series(1,5) n;",
        )?;
        let plugin = if dynamic {
            load_plugin("bootstrap_postgres")?
        } else {
            PluginLibrary::from_definition(drasi_bootstrap_postgres::plugin()?)?
        };
        let factory = plugin
            .bootstrap_factories()
            .iter()
            .find(|f| {
                f.metadata().implementation.name.as_ref()
                    == drasi_bootstrap_postgres::POSTGRES_SNAPSHOT
            })
            .context("standalone PostgreSQL bootstrap")?
            .clone();
        let provider = Arc::new(computation::PluginBootstrapNodeFactory::new(factory));
        let mut spec = provider.specification_from_config(id("snapshot"), json!({
            "host":"127.0.0.1", "port": database.port, "database":"postgres", "user":"snapshot_reader",
            "sslMode":"disable", "tables":["stocks"], "maxDurationMs":20000
        }))?;
        let secret = resource("reader-settings");
        spec.configuration.insert(
            "password".into(),
            ConfigurationValue::Reference {
                resource: secret.clone(),
                key: "postgres".into(),
                secret: true,
            },
        );
        let out = PortId::try_new("out")?;
        let schema = GraphChangeCodec::schema().descriptor().clone();
        let port = TablePort(ComponentDescriptor::try_new(
            id("stocks"),
            vec![
                PortDescriptor::new(
                    out.clone(),
                    PortDirection::Output,
                    schema.clone(),
                    Default::default(),
                ),
                PortDescriptor::bootstrap(
                    PortId::try_new("bootstrap")?,
                    PortDirection::Input,
                    schema.clone(),
                    Default::default(),
                ),
                PortDescriptor::bootstrap(
                    PortId::try_new("snapshot")?,
                    PortDirection::Output,
                    schema,
                    Default::default(),
                )
                .for_data_port(out.clone()),
            ],
        )?);
        let edge = EdgeDefinition::new(
            endpoint("snapshot", "snapshot"),
            endpoint("stocks", "bootstrap"),
        );
        let components = ComponentBatch::builder()
            .declare_resource(ResourceSpecification {
                id: secret.clone(),
                role: ResourceRole::SecretStore,
                ownership: ResourceOwnership::Borrowed,
                binding: "reader-settings".into(),
            })?
            .provide_resource(
                secret,
                ResourceHandle::new(
                    ResourceRole::SecretStore,
                    Arc::new(ConfigurationResolverResource(Arc::new(Settings(json!(
                        password
                    ))))),
                ),
            )?
            .source(ComponentName::try_new("stocks")?, Box::new(port))
            .component(ComponentName::try_new("snapshot")?, spec, provider)
            .bind_stream(endpoint("stocks", "out"), stream("stocks"))
            .connect(edge.clone(), Box::new(BoundedPipeConfig { capacity: 1 }))
            .build()?;
        let core = DrasiLib::builder()
            .with_id(INSTANCE)
            .with_allow_external_component_ids(true)
            .with_components(components)
            .build()
            .await?;
        let observed = tokio::time::timeout(TIMEOUT, async {
            core.start().await?;
            for name in ["stocks", "snapshot"] {
                core.component_by_id(&id(name))?.wait_started().await?;
            }
            let handle = core
                .output_catalogue()?
                .resolve(&OutputEndpoint::new(id("stocks"), out))?;
            let stream = handle.current_state(Default::default()).await?;
            let file = handle
                .current_state(CurrentStateOptions {
                    transfer: StateTransfer::TemporaryFile {
                        max_file_bytes: 65536_u64.try_into()?,
                    },
                    ..Default::default()
                })
                .await?;
            database.sql(
                "BEGIN; UPDATE stocks SET value=41 WHERE id=4; DELETE FROM stocks WHERE id=5;
                          INSERT INTO stocks VALUES(6,60); COMMIT;",
            )?;
            let before = BTreeMap::from([(1, 10), (2, 20), (3, 30), (4, 40), (5, 50)]);
            assert_eq!(values(stream).await?, before);
            assert_eq!(values(file).await?, before);
            assert_eq!(
                values(handle.current_state(Default::default()).await?).await?,
                BTreeMap::from([(1, 10), (2, 20), (3, 30), (4, 41), (6, 60)])
            );
            assert_eq!(
                database.sql("SELECT count(*) FROM pg_replication_slots;")?,
                "0"
            );
            let graph = core.computation_control()?.observed();
            assert_eq!(graph.relationships.keys().collect::<Vec<_>>(), [&edge]);
            Ok::<_, anyhow::Error>(())
        })
        .await;
        let stopped = core.shutdown().await;
        observed??;
        stopped?;
    }
    database.remove()
}

fn libraries(dynamic: bool) -> Result<Vec<Arc<PluginLibrary>>> {
    if !dynamic {
        return [
            drasi_source_postgres::plugin()?,
            drasi_bootstrap_postgres::plugin()?,
            drasi_source_http::plugin()?,
            drasi_bootstrap_http::plugin()?,
        ]
        .into_iter()
        .map(PluginLibrary::from_definition)
        .collect();
    }
    [
        "source_postgres",
        "bootstrap_postgres",
        "source_http",
        "bootstrap_http",
    ]
    .into_iter()
    .map(load_plugin)
    .collect()
}

/// The query plugin's `QueryConfig` authoring factory, defined once so that
/// the graph and the instance use the same factory.
fn query_factory() -> Result<Arc<dyn ComponentFactory>> {
    static FACTORY: std::sync::OnceLock<Arc<dyn ComponentFactory>> = std::sync::OnceLock::new();
    if let Some(factory) = FACTORY.get() {
        return Ok(factory.clone());
    }
    let factory =
        PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?.query_factory()?;
    Ok(FACTORY.get_or_init(|| factory).clone())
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

fn factory<'a>(
    library: &'a PluginLibrary,
    name: &str,
) -> Result<&'a Arc<computation::PluginComponentFactory>> {
    library
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == name)
        .with_context(|| format!("{name} factory"))
}

fn bootstrap_factory(
    library: &PluginLibrary,
    name: &str,
) -> Result<Arc<PluginBootstrapNodeFactory>> {
    Ok(Arc::new(PluginBootstrapNodeFactory::new(
        library
            .bootstrap_factories()
            .iter()
            .find(|factory| factory.metadata().implementation.name.as_ref() == name)
            .with_context(|| format!("{name} bootstrap factory"))?
            .clone(),
    )))
}

/// Adds a query with its storage, progress, results outlet and edges.
fn query(
    builder: ComponentBatchBuilder,
    label: &str,
    text: &str,
    joins: Value,
    inputs: &[&str],
    indexes: Arc<dyn ComputationIndexProvider>,
    progress: Arc<QuerySourceProgress>,
) -> Result<ComponentBatchBuilder> {
    let capabilities = if indexes.is_volatile() {
        ResourceCapabilities::VOLATILE
    } else {
        ResourceCapabilities::DURABLE
    };
    let mut builder = builder
        .declare_resource(ResourceSpecification {
            id: resource(&format!("{label}-indexes")),
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Borrowed,
            binding: format!("{label}-indexes").into(),
        })?
        .provide_resource(
            resource(&format!("{label}-indexes")),
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, indexes),
        )?
        .declare_resource(ResourceSpecification {
            id: resource(&format!("{label}-progress")),
            role: ResourceRole::Checkpoint,
            ownership: ResourceOwnership::Borrowed,
            binding: format!("{label}-progress").into(),
        })?
        .provide_resource(
            resource(&format!("{label}-progress")),
            ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(QuerySourceProgressResource(progress)),
            )
            .with_capabilities(capabilities),
        )?;
    let mut specification = query_factory()?.specification_from_config(
        id(label),
        json!({
            "query": text, "stream": stream(label), "outbox_capacity": 8,
            "execution": {"joins": joins},
        }),
    )?;
    specification.dependencies = BTreeMap::from([
        (
            "indexes".into(),
            vec![resource(&format!("{label}-indexes"))],
        ),
        ("catalog".into(), vec![resource("catalog")]),
        (
            "source_progress".into(),
            vec![resource(&format!("{label}-progress"))],
        ),
    ]);
    let outlets = FactoryRegistry::standard()
        .get(
            &QueryResultsOutletFactory::default()
                .descriptor()
                .implementation,
        )
        .cloned()
        .context("query results outlet factory")?;
    let results = format!("{label}-results");
    let outlet = ComponentSpecification {
        descriptor: QueryResultsOutlet::new(
            id(&results),
            QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?,
        )
        .descriptor()
        .clone(),
        role: ComponentRole::Sink,
        completion: Some(SinkCompletion::Handled),
        implementation: outlets.descriptor().implementation.clone(),
        configuration_version: 1,
        configuration: BTreeMap::new(),
        dependencies: BTreeMap::from([("catalog".into(), vec![resource("catalog")])]),
    };
    builder = builder
        .component(
            ComponentName::try_new(label)?,
            specification,
            query_factory()?,
        )
        .component(ComponentName::try_new(results.clone())?, outlet, outlets)
        .bind_stream(endpoint(label, "out"), stream(label))
        .connect(
            EdgeDefinition::new(endpoint(label, "out"), endpoint(&results, "in")),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        );
    for input in inputs {
        builder = builder.connect(
            EdgeDefinition::new(endpoint(input, "out"), endpoint(label, "in")),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        );
    }
    Ok(builder)
}

async fn query_rows(core: &DrasiLib, label: &str) -> Result<Vec<Value>> {
    let mut rows = core
        .get_query_results_by_name(&ComponentName::try_new(label)?)
        .await?;
    rows.sort_by_key(Value::to_string);
    Ok(rows)
}

async fn wait_rows(core: &DrasiLib, label: &str, expected: Value) -> Result<()> {
    let mut actual = None;
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let current = query_rows(core, label).await;
            if current.as_ref().is_ok_and(|rows| json!(rows) == expected) {
                return;
            }
            actual = Some(current);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .with_context(|| format!("{label} did not reach {expected}: {actual:?}"))
}

/// A memory query joining a coordinated `drasi.postgres/changes` source with
/// an HTTP source initializes from both paired providers: its PostgreSQL
/// snapshot comes from a temporary slot while the source streams for a
/// durable sibling, and includes a write committed while its HTTP snapshot
/// is held. It then follows both live streams. Restarting it takes both
/// snapshots again, without restarting the walsender or touching the
/// sibling.
async fn composition(dynamic: bool) -> Result<()> {
    let mut database = Database::new()?;
    database.wait_ready().await?;
    database.sql(
        "CREATE TABLE stocks(id INTEGER PRIMARY KEY, symbol TEXT, name TEXT);
         INSERT INTO stocks VALUES (1, 'AAPL', 'before');
         CREATE PUBLICATION composition FOR TABLE stocks WITH (publish = 'insert, update, delete');",
    )?;
    let libraries = libraries(dynamic)?;
    let directory = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let entered = Arc::new(Notify::new());
    let gate = Arc::new(Semaphore::new(0));
    let snapshots = Arc::new(AtomicUsize::new(0));
    let (shutdown, stopped) = oneshot::channel();
    let route = {
        let (entered, gate, snapshots) = (entered.clone(), gate.clone(), snapshots.clone());
        get(move || {
            let (entered, gate, snapshots) = (entered.clone(), gate.clone(), snapshots.clone());
            async move {
                snapshots.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                let _permit = gate.acquire().await.expect("test gate");
                Json(json!({"items":[{"id":"price_AAPL","symbol":"AAPL","price":175.5}]}))
            }
        })
    };
    let http = tokio::spawn(async move {
        axum::serve(listener, Router::new().route("/prices", route))
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
    });
    let result = async {
        let positions = Arc::new(QuerySourceProgress::new(
            ComponentBatch::GRAPH_ID,
            id("positions"),
        )?);
        let joined = Arc::new(QuerySourceProgress::new(
            ComponentBatch::GRAPH_ID,
            id("joined"),
        )?);
        let postgres = factory(&libraries[0], drasi_source_postgres::POSTGRES_ROWS)?.clone();
        let mut configuration = database.coordinated(json!({
            "stream": stream("stocks"), "coordinatedSnapshot": true, "persistent": true,
        }));
        configuration
            .as_object_mut()
            .expect("settings object")
            .remove("password");
        let mut source = postgres.specification(id("stocks"), configuration)?;
        source.configuration.insert(
            "password".into(),
            ConfigurationValue::Reference {
                resource: resource("settings"),
                key: "postgres".into(),
                secret: true,
            },
        );
        source.dependencies.insert(
            drasi_source_postgres::PROGRESS_DEPENDENCY.into(),
            vec![resource("view")],
        );
        let paired = bootstrap_factory(&libraries[1], drasi_bootstrap_postgres::POSTGRES_ROW_BOOTSTRAP)?;
        let price_port = StdListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let prices = factory(&libraries[2], drasi_source_http::HTTP_SOURCE)?.clone();
        let price_snapshot = bootstrap_factory(&libraries[3], drasi_bootstrap_http::HTTP_BOOTSTRAP)?;
        let mut builder = ComponentBatch::builder();
        for (name, role, ownership, handle) in [
            (
                "settings",
                ResourceRole::SecretStore,
                ResourceOwnership::Borrowed,
                ResourceHandle::new(
                    ResourceRole::SecretStore,
                    Arc::new(ConfigurationResolverResource(Arc::new(Settings(
                        database.settings()["password"].clone(),
                    )))),
                ),
            ),
            (
                "view",
                ResourceRole::IndexBackend,
                ResourceOwnership::Borrowed,
                QueryIndexProviderResource::handle(
                    ResourceRole::IndexBackend,
                    rocksdb(&directory.path().join("view"))?,
                ),
            ),
            (
                "catalog",
                ResourceRole::QueryCatalog,
                ResourceOwnership::Graph,
                ResourceHandle::new(
                    ResourceRole::QueryCatalog,
                    Arc::new(QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?),
                ),
            ),
        ] {
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: resource(name),
                    role,
                    ownership,
                    binding: name.into(),
                })?
                .provide_resource(resource(name), handle)?;
        }
        builder = builder
            .component(ComponentName::try_new("stocks")?, source, postgres)
            .component(
                ComponentName::try_new("snapshot")?,
                paired.specification_from_config(id("snapshot"), json!({}))?,
                paired,
            )
            .component(
                ComponentName::try_new("price-feed")?,
                prices.specification(
                    id("price-feed"),
                    json!({"stream": stream("price-feed"), "host": "127.0.0.1", "port": price_port}),
                )?,
                prices,
            )
            .component(
                ComponentName::try_new("price-snapshot")?,
                price_snapshot.specification_from_config(id("price-snapshot"), json!({
                    "outputCapacity": 1,
                    "settings": {"endpoints": [{"url": format!("http://{address}/prices"),
                        "response": {"itemsPath": "$.items", "mappings": [{"elementType": "node", "template": {
                            "id": "{{item.id}}", "labels": ["stock_prices"],
                            "properties": {"symbol": "{{item.symbol}}", "price": "{{item.price}}"}}}]}}],
                        "maxRetries": 0, "timeoutSeconds": 20}
                }))?,
                price_snapshot,
            )
            .bind_stream(endpoint("stocks", "out"), stream("stocks"))
            .bind_stream(endpoint("price-feed", "out"), stream("price-feed"))
            .connect(
                EdgeDefinition::new(endpoint("snapshot", "snapshot"), endpoint("stocks", "bootstrap")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            )
            .connect(
                EdgeDefinition::new(
                    endpoint("price-snapshot", "snapshot"),
                    endpoint("price-feed", "bootstrap"),
                ),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            );
        builder = query(
            builder,
            "positions",
            "MATCH (s:stocks) RETURN s.id AS id, s.name AS name",
            json!([]),
            &["stocks"],
            rocksdb(&directory.path().join("positions"))?,
            positions.clone(),
        )?;
        builder = query(
            builder,
            "joined",
            "MATCH (s:stocks)-[:HAS_PRICE]->(p:stock_prices) RETURN s.name AS name, p.price AS price",
            json!([{"id": "HAS_PRICE", "keys": [
                {"label": "stocks", "property": "symbol"},
                {"label": "stock_prices", "property": "symbol"}]}]),
            &["stocks", "price-feed"],
            Arc::new(InMemoryComputationProvider),
            joined.clone(),
        )?;
        let core = DrasiLib::builder()
            .with_id(INSTANCE)
            .with_allow_external_component_ids(true)
            .with_query_factory(query_factory()?)
            .with_components(builder.build()?)
            .build()
            .await?;
        let walsender = || {
            database.sql(
                "SELECT coalesce(string_agg(active_pid::text, ','), '') FROM pg_replication_slots \
                 WHERE slot_name LIKE 'drasi\\_%' AND NOT temporary",
            )
        };
        let proof = async {
            let start = async {
                core.start().await?;
                core.component_by_name(&ComponentName::try_new("joined")?)?
                    .wait_started()
                    .await?;
                Result::<()>::Ok(())
            };
            let concurrent = async {
                entered.notified().await;
                database.sql("UPDATE stocks SET name='during-snapshot' WHERE id=1")?;
                anyhow::ensure!(
                    !joined.snapshot().bootstrap_complete,
                    "the composition completed early"
                );
                gate.add_permits(1);
                Result::<()>::Ok(())
            };
            tokio::time::timeout(TIMEOUT, async { tokio::try_join!(start, concurrent) })
                .await
                .with_context(|| {
                    format!(
                        "composition startup: HTTP requests={}",
                        snapshots.load(Ordering::SeqCst)
                    )
                })??;
            wait_rows(&core, "joined", json!([{"name": "during-snapshot", "price": 175.5}])).await?;
            wait_rows(&core, "positions", json!([{"id": 1, "name": "during-snapshot"}])).await?;
            anyhow::ensure!(
                joined.snapshot().bootstrap_complete && !joined.snapshot().persistent,
                "wrong query completion or durability"
            );
            drasi_http_common::client::builder()?.build()?
                .post(format!(
                    "http://127.0.0.1:{price_port}/sources/{}/events",
                    id("price-feed")
                ))
                .json(&json!({"operation": "update", "element": {"type": "node", "id": "price_AAPL",
                    "labels": ["stock_prices"], "properties": {"symbol": "AAPL", "price": 200.0}}}))
                .send()
                .await?
                .error_for_status()?;
            wait_rows(&core, "joined", json!([{"name": "during-snapshot", "price": 200.0}])).await?;
            database.sql(
                "BEGIN; UPDATE stocks SET name='rolled-back' WHERE id=1; ROLLBACK;
                 UPDATE stocks SET name='live' WHERE id=1;",
            )?;
            wait_rows(&core, "joined", json!([{"name": "live", "price": 200.0}])).await?;
            wait_rows(&core, "positions", json!([{"id": 1, "name": "live"}])).await?;
            let pid = walsender()?;
            anyhow::ensure!(!pid.is_empty() && !pid.contains(','), "one streaming main slot: {pid}");

            // Restart only the memory query: it takes both snapshots again.
            let handle = core.component_by_name(&ComponentName::try_new("joined")?)?;
            handle.stop().await?;
            database.sql("UPDATE stocks SET name='offline' WHERE id=1")?;
            gate.add_permits(1);
            handle.start().await?;
            wait_rows(&core, "joined", json!([{"name": "offline", "price": 175.5}])).await?;
            wait_rows(&core, "positions", json!([{"id": 1, "name": "offline"}])).await?;
            anyhow::ensure!(
                snapshots.load(Ordering::SeqCst) == 2,
                "price initialization was skipped or duplicated"
            );
            anyhow::ensure!(walsender()? == pid, "the walsender restarted");
            anyhow::ensure!(
                positions.snapshot().reset_generation == 0,
                "the durable sibling was reset"
            );
            Result::<()>::Ok(())
        }
        .await;
        let cleanup = core.shutdown().await.map_err(anyhow::Error::from);
        match (proof, cleanup) {
            (Err(primary), Err(cleanup)) => Err(drasi_lib::error::OperationFailures::new(
                "composition proof and cleanup failed",
                vec![primary, cleanup],
            )
            .into()),
            (Err(error), _) | (_, Err(error)) => Err(error),
            _ => Ok(()),
        }
    }
    .await;
    gate.close();
    let _ = shutdown.send(());
    let http_cleanup = tokio::time::timeout(TIMEOUT, http)
        .await
        .context("HTTP fixture cleanup")??;
    let database_cleanup = database.remove();
    let failures: Vec<_> = [result, http_cleanup.map_err(Into::into), database_cleanup]
        .into_iter()
        .filter_map(Result::err)
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(drasi_lib::error::OperationFailures::new("composition failed", failures).into())
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and rebuilt PostgreSQL/HTTP libraries"]
async fn postgres_http_composition_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        composition(dynamic).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and rebuilt PostgreSQL/HTTP libraries"]
async fn postgres_http_composition_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        composition(dynamic).await?;
    }
    Ok(())
}
