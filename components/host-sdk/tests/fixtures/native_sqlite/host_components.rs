// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Static and dynamically loaded SQLite source/bootstrap qualification.

use anyhow::{Context, Result};
use drasi_computation_source_sqlite::{
    SqliteConfig, SqliteOutput, SqliteReplayConfig, TableKeyConfig,
};
use drasi_core::computation::{ComputationIndexProvider, InMemoryComputationProvider};
use drasi_host_sdk::computation::{self, NativePlugin};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::{computation::v1::*, DrasiLib};
use serde_json::{json, Value};
use std::{
    net::TcpListener,
    num::{NonZeroU64, NonZeroUsize},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const INSTANCE: &str = "native-sqlite-components";
const DEADLINE: Duration = Duration::from_secs(10);

#[path = "coordinated.rs"]
mod coordinated;

type Events = Arc<Mutex<Vec<ChangeEnvelope>>>;
struct Capture {
    descriptor: ComponentDescriptor,
    events: Events,
}
#[async_trait::async_trait]
impl ComputationComponent for Capture {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait::async_trait]
impl EnvelopeSink for Capture {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        let mut events = self
            .events
            .lock()
            .map_err(|_| anyhow::anyhow!("SQLite result capture poisoned"))?;
        anyhow::ensure!(events.len() < 64, "SQLite fixture result bound exceeded");
        events.push(input.envelope);
        Ok(())
    }
}

struct Hosted {
    core: DrasiLib,
    results: Vec<Results>,
    handled: Vec<Events>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransactionMode {
    Volatile,
    Replay,
    Shared,
}

fn id(value: &str) -> ComponentId {
    let uuid = match value {
        "source" => "00000000-0000-0000-0000-00000000004d",
        "provider" => "00000000-0000-0000-0000-00000000004e",
        "first" => "00000000-0000-0000-0000-000000000081",
        "second" => "00000000-0000-0000-0000-000000000082",
        "third" => "00000000-0000-0000-0000-000000000083",
        "first-sink" => "00000000-0000-0000-0000-000000000181",
        "second-sink" => "00000000-0000-0000-0000-000000000182",
        "first-results" => "00000000-0000-0000-0000-000000000281",
        "second-results" => "00000000-0000-0000-0000-000000000282",
        "third-results" => "00000000-0000-0000-0000-000000000283",
        other => panic!("unknown SQLite fixture component: {other}"),
    };
    ComponentId::try_new(uuid).expect("fixture UUID")
}
fn endpoint(component: &str, port: &str) -> Endpoint {
    Endpoint::new(id(component), PortId::try_new(port).expect("test port"))
}
fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("positive test bound")
}
fn millis(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).expect("positive test deadline")
}
fn settings(path: &Path) -> SqliteConfig {
    SqliteConfig {
        path: Some(path.to_owned()),
        tables: vec!["items".into()],
        table_keys: Vec::new(),
        output: SqliteOutput::Changes,
        replay: None,
        transactions: SourceTransactionLimits {
            max_changes: size(64),
            max_bytes: size(1 << 20),
            max_duration_ms: millis(5000),
        },
        max_sql_bytes: size(65536),
        command_capacity: size(8),
        output_capacity: size(4),
        shutdown_timeout_ms: millis(5000),
    }
}

/// The flat camelCase factory configuration for an engine configuration.
pub(crate) fn flat(config: &SqliteConfig, port: Option<u16>, coordinated: bool) -> Value {
    let mut value = json!({
        "stream": "sqlite/out",
        "tables": config.tables,
        "tableKeys": config
            .table_keys
            .iter()
            .map(|key| json!({"table": key.table, "keyColumns": key.key_columns}))
            .collect::<Vec<_>>(),
        "maxTransactionChanges": config.transactions.max_changes,
        "maxTransactionBytes": config.transactions.max_bytes,
        "maxTransactionDurationMs": config.transactions.max_duration_ms,
        "maxSqlBytes": config.max_sql_bytes,
        "commandCapacity": config.command_capacity,
        "outputCapacity": config.output_capacity,
        "shutdownTimeoutMs": config.shutdown_timeout_ms,
        "pageSize": config.transactions.max_changes,
    });
    if let Some(path) = &config.path {
        value["path"] = json!(path);
    }
    if let Some(replay) = &config.replay {
        value["maxJournalTransactions"] = json!(replay.max_transactions);
        value["maxJournalBytes"] = json!(replay.max_bytes);
        value["coordinatedSnapshot"] = json!(coordinated);
    }
    if let Some(port) = port {
        value["restApi"] = json!(true);
        value["restPort"] = json!(port);
    }
    value
}

fn load(package: &str) -> Result<Arc<NativePlugin>> {
    let directory = match std::env::var_os("DRASI_NATIVE_PLUGIN_DIR") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()?
            .parent()
            .context("test executable directory")?
            .parent()
            .context("native library directory")?
            .join("plugins"),
    };
    let library = directory.join(format!(
        "{}{}{}",
        std::env::consts::DLL_PREFIX,
        package.replace('-', "_"),
        std::env::consts::DLL_SUFFIX,
    ));
    anyhow::ensure!(
        library.is_file(),
        "build {package} --features dynamic-plugin before running this test"
    );
    computation::load(library)
}

struct Plugins {
    source: Arc<NativePlugin>,
    bootstrap: Arc<NativePlugin>,
}
fn plugins(dynamic: bool) -> Result<Plugins> {
    let plugins = if dynamic {
        Plugins {
            source: load("drasi-computation-source-sqlite")?,
            bootstrap: load("drasi-computation-bootstrap-sqlite")?,
        }
    } else {
        Plugins {
            source: NativePlugin::from_definition(drasi_computation_source_sqlite::plugin()?)?,
            bootstrap: NativePlugin::from_definition(drasi_computation_bootstrap_sqlite::plugin()?)?,
        }
    };
    anyhow::ensure!(
        plugins.source.factories().len() == 4,
        "unexpected SQLite source catalogue"
    );
    anyhow::ensure!(
        plugins.bootstrap.factories().is_empty(),
        "bootstrap library must not invent a component"
    );
    Ok(plugins)
}

/// A plugin query's committed result-set reader.
type Results = Arc<dyn SnapshotProvider>;

/// The statically linked continuous query plugin, defined once so that every
/// declaration of a test uses the same actual factories.
fn query_plugin() -> Result<Arc<NativePlugin>> {
    static PLUGIN: std::sync::OnceLock<Arc<NativePlugin>> = std::sync::OnceLock::new();
    if let Some(plugin) = PLUGIN.get() {
        return Ok(plugin.clone());
    }
    let plugin = NativePlugin::from_definition(drasi_computation_transformer_query::plugin()?)?;
    Ok(PLUGIN.get_or_init(|| plugin).clone())
}

/// The query plugin's `QueryConfig` authoring factory.
fn query_factory() -> Arc<dyn ComponentFactory> {
    query_plugin()
        .and_then(|plugin| plugin.query_factory())
        .expect("query authoring factory")
}

/// The query plugin's indexed query factory.
fn indexed_query_factory() -> Result<Arc<computation::NativeFactory>> {
    query_plugin()?
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == "drasi.query/indexed")
        .cloned()
        .context("indexed query factory")
}

fn result_reader(query: &computation::NativeComponentProxy) -> Result<Results> {
    query
        .output_readers()
        .ports()
        .get(&PortId::try_new("out")?)
        .and_then(|readers| readers.snapshot())
        .cloned()
        .context("query result snapshot reader")
}

async fn values(results: &Results) -> Result<Vec<Value>> {
    let mut values = results
        .snapshot()
        .await?
        .records()
        .values()
        .map(|record| {
            Ok(QueryChangeCodec::row_values_to_json(
                &QueryChangeCodec::decode_row(record)?.values,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    values.sort_by_key(|row| row["id"].as_i64());
    Ok(values)
}

async fn wait_values(results: &[Results], expected: &[Value]) -> Result<()> {
    let mut actual = Vec::new();
    tokio::time::timeout(DEADLINE, async {
        loop {
            actual.clear();
            for results in results {
                actual.push(values(results).await);
            }
            if actual
                .iter()
                .all(|rows| rows.as_ref().is_ok_and(|rows| rows == expected))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .with_context(|| format!("SQLite queries did not reach {expected:?}: {actual:?}"))
}

async fn ordinary_graph(
    plugins: &Plugins,
    path: &Path,
    port: u16,
    keys: Vec<TableKeyConfig>,
) -> Result<Hosted> {
    let factory = plugins
        .source
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_computation_source_sqlite::SQLITE_CHANGES
        })
        .context("SQLite changes factory")?;
    let mut config = settings(path);
    config.table_keys = keys.clone();
    let source = factory.create_component(id("source"), flat(&config, Some(port), false))?;
    let mut builder = ComponentBatch::builder()
        .source(
            drasi_lib::computation::v1::ComponentName::try_new("source")
                .expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(endpoint("source", "out"), StreamId::try_new("sqlite/out")?);
    let mut results = Vec::new();
    let mut handled = Vec::new();
    for name in ["first", "second"] {
        let bootstrap = plugins.bootstrap.bootstrap_factories().iter().find(|factory| {
            factory.metadata().implementation.name.as_ref() == "drasi.sqlite/file-bootstrap"
        }).context("SQLite file bootstrap")?.create_provider(
            id(name),
            json!({
                "path":path,"tables":["items"],
                "tableKeys":keys.iter().map(|key| json!({"table":key.table,"keyColumns":key.key_columns})).collect::<Vec<_>>(),
                "maxTables":8,"maxBytes":1048576,
                "maxDurationMs":5000,"outputCapacity":2,"shutdownTimeoutMs":5000,
            }),
            Some(drasi_computation_plugin_sdk::Scope {
                instance_id: INSTANCE.into(), graph_id: ComponentBatch::GRAPH_ID.into(), generation: 1,
            }),
            None,
            drasi_computation_plugin_sdk::BootstrapSession::new(
                Some(drasi_computation_plugin_sdk::ServedSource {
                    source: id("source"),
                    stream: StreamId::try_new("sqlite/out")?,
                }),
                None,
            ),
        )?;
        let mut query = indexed_query_factory()?.create_component_with_processing(
            id(name),
            json!({
                "query": "MATCH (n:items) RETURN n.id AS id,n.value AS value",
                "stream": format!("{name}/out"), "outboxCapacity": 32,
                "volatile": true, "bootstrap": true,
            }),
            drasi_computation_plugin_sdk::Scope {
                instance_id: INSTANCE.into(),
                graph_id: ComponentBatch::GRAPH_ID.into(),
                generation: 1,
            },
            Arc::new(InMemoryComputationProvider),
        )?;
        query.bind_bootstrap_provider(Arc::new(computation::NativeBootstrapResource(bootstrap)))?;
        results.push(result_reader(&query)?);
        let sink = format!("{name}-sink");
        let events: Events = Arc::default();
        let capture = Capture {
            descriptor: ComponentDescriptor::try_new(
                id(&sink),
                vec![PortDescriptor::new(
                    PortId::try_new("in")?,
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?,
            events: events.clone(),
        };
        handled.push(events);
        builder = builder
            .transformer(
                drasi_lib::computation::v1::ComponentName::try_new(name)
                    .expect("fixture component name"),
                Box::new(query),
            )
            .sink(
                drasi_lib::computation::v1::ComponentName::try_new(sink.as_str())
                    .expect("fixture component name"),
                Box::new(capture),
            )
            .bind_stream(
                endpoint(name, "out"),
                StreamId::try_new(format!("{name}/out"))?,
            )
            .connect(
                EdgeDefinition::new(endpoint("source", "out"), endpoint(name, "in")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            )
            .connect(
                EdgeDefinition::new(endpoint(name, "out"), endpoint(&sink, "in")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            );
    }
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(query_factory())
        .with_id(INSTANCE)
        .with_components(builder.build()?)
        .build()
        .await?;
    Ok(Hosted {
        core,
        results,
        handled,
    })
}

fn port() -> Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standalone_source_reads_pin_the_sqlite_view_without_a_subscriber() -> Result<()> {
    use drasi_core::models::{Element, ElementValue, SourceChange};

    async fn ids(mut read: CurrentStateRead) -> Result<Vec<i64>> {
        anyhow::ensure!(
            read.cursor().is_none(),
            "a datastore read has no live output cursor"
        );
        let mut ids = Vec::new();
        while let Some(batch) = read.next_batch().await? {
            anyhow::ensure!(
                batch.changes().operations().len() <= 2 && batch.changes().is_append_only()
            );
            for change in GraphChangeCodec::decode_changes(&batch)? {
                let SourceChange::Insert {
                    element: Element::Node { properties, .. },
                } = change
                else {
                    anyhow::bail!("expected a full SQLite row")
                };
                let Some(ElementValue::Integer(id)) = properties.get("id") else {
                    anyhow::bail!("snapshot missed the row id")
                };
                ids.push(*id);
            }
        }
        anyhow::ensure!(
            read.into_follow().is_err(),
            "a one-shot read cannot follow live changes"
        );
        ids.sort_unstable();
        Ok(ids)
    }

    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("independent.db");
        rusqlite::Connection::open(&path)?.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE items(id INTEGER PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO items VALUES (1,'one'),(2,'two'),(3,'three'),(4,'four'),(5,'five');",
        )?;
        let port = port()?;
        let source = plugins
            .source
            .factories()
            .iter()
            .find(|f| {
                f.metadata().implementation.name.as_ref()
                    == drasi_computation_source_sqlite::SQLITE_CHANGES
            })
            .context("SQLite changes factory")?
            .clone();
        let factory = plugins
            .bootstrap
            .bootstrap_factories()
            .iter()
            .find(|f| f.metadata().implementation.name.as_ref() == "drasi.sqlite/file-bootstrap")
            .context("SQLite file snapshot factory")?
            .clone();
        let provider = Arc::new(computation::NativeBootstrapNodeFactory::new(factory));
        let seed_edge = EdgeDefinition::new(
            endpoint("provider", "snapshot"),
            endpoint("source", "bootstrap"),
        );
        let batch = ComponentBatch::builder()
            .component(ComponentName::try_new("source")?, source.specification(id("source"), flat(&settings(&path), Some(port), false))?, source)
            .component(ComponentName::try_new("provider")?, provider.specification_from_config(id("provider"), json!({"path":path,"tables":["items"],"outputCapacity":1,"maxDurationMs":10000}))?, provider)
            .connect(seed_edge.clone(), Box::new(BoundedPipeConfig { capacity: 1 }))
            .bind_stream(endpoint("source", "out"), StreamId::try_new("sqlite/out")?)
            .build()?;
        let core = DrasiLib::builder()
            .with_id(INSTANCE)
            .with_allow_external_component_ids(true)
            .with_components(batch)
            .build()
            .await?;
        let result = tokio::time::timeout(DEADLINE, async {
            core.start().await?;
            for component in ["source", "provider"] {
                core.component_by_id(&id(component))?.wait_started().await?;
            }
            let catalogue = core.output_catalogue()?;
            let output = OutputEndpoint::new(id("source"), PortId::try_new("out")?);
            let handle = catalogue.resolve(&output)?;
            anyhow::ensure!(catalogue.describe(&output)?.current_state == Provision::Provided);
            let options = |transfer| CurrentStateOptions {
                transfer,
                batches: SnapshotBatchLimits {
                    max_records: size(2),
                    ..Default::default()
                },
            };
            let stream = options(StateTransfer::Stream);
            let file = options(StateTransfer::TemporaryFile {
                max_file_bytes: millis(1 << 20),
            });
            let mut stalled = handle.current_state(stream).await?;
            let before = handle.current_state(stream).await?;
            let sealed = handle.current_state(file).await?;
            let client = reqwest::Client::builder().timeout(DEADLINE).build()?;
            client
                .post(format!("http://127.0.0.1:{port}/api/tables/items"))
                .json(&json!({"id":6,"value":"live"}))
                .send()
                .await?
                .error_for_status()?;
            assert_eq!(ids(before).await?, [1, 2, 3, 4, 5]);
            assert_eq!(ids(sealed).await?, [1, 2, 3, 4, 5]);
            assert_eq!(
                ids(handle.current_state(stream).await?).await?,
                [1, 2, 3, 4, 5, 6]
            );
            let observed = core.computation_control()?.observed();
            assert_eq!(
                observed.relationships.keys().collect::<Vec<_>>(),
                [&seed_edge]
            );
            core.component_by_id(&id("provider"))?.stop().await?;
            assert!(matches!(
                stalled.next_batch().await,
                Err(OutputReadError::Retired)
            ));
            Ok::<_, anyhow::Error>(())
        })
        .await;
        let cleanup = core.shutdown().await;
        result??;
        cleanup?;
    }
    Ok(())
}

async fn memory_file_bootstrap_and_rest() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.db");
        rusqlite::Connection::open(&path)?.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO items VALUES(1,'snapshot');",
        )?;
        let port = port()?;
        let url = format!("http://127.0.0.1:{port}");
        let client = reqwest::Client::builder().timeout(DEADLINE).build()?;
        let Hosted {
            core,
            results,
            handled,
        } = ordinary_graph(&plugins, &path, port, Vec::new()).await?;
        let result = async {
            core.start().await?;
            for name in ["first", "second", "source", "first-sink", "second-sink"] {
                let component_name =
                    drasi_core_types::ComponentName::try_new(name).expect("fixture component name");
                tokio::time::timeout(
                    DEADLINE,
                    core.component_by_name(&component_name)?.wait_started(),
                )
                .await
                .with_context(|| {
                    format!(
                        "SQLite {name} startup (dynamic={dynamic}): {:?}",
                        core.component_by_name(&component_name)
                            .map(|component| component.observed())
                    )
                })??;
            }
            wait_values(&results, &[json!({"id":1,"value":"snapshot"})]).await?;
            let schema = core
                .get_source_schema_by_name(
                    &drasi_core_types::ComponentName::try_new("source")
                        .expect("fixture component name"),
                )
                .await?
                .context("public native source schema")?;
            anyhow::ensure!(
                schema.nodes.len() == 1 && schema.nodes[0].label == "items",
                "DrasiLib inspection did not use actual SQLite data schema"
            );
            anyhow::ensure!(
                schema.nodes[0]
                    .properties
                    .iter()
                    .map(|property| property.name.as_str())
                    .collect::<Vec<_>>()
                    == ["id", "value"],
                "source configuration fields were exposed as data columns"
            );
            let merged = core.get_graph_schema().await?;
            anyhow::ensure!(
                merged
                    .nodes
                    .get("items")
                    .is_some_and(|node| node.sources.contains(
                        &drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000004d"
                        )
                        .expect("fixture UUID")
                    )),
                "native SQLite was omitted from public graph schema"
            );
            let tables: Value = client
                .get(format!("{url}/api/tables"))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            anyhow::ensure!(
                tables == json!(["items"]),
                "REST exposed unexpected tables: {tables}"
            );
            let response: Value = client
                .post(format!("{url}/api/tables/items"))
                .json(&json!({"id":2,"value":"insert"}))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            anyhow::ensure!(
                response == json!({"success":true}),
                "SQL insert acknowledgement differs"
            );
            wait_values(
                &results,
                &[
                    json!({"id":1,"value":"snapshot"}),
                    json!({"id":2,"value":"insert"}),
                ],
            )
            .await?;
            client
                .put(format!("{url}/api/tables/items/2"))
                .json(&json!({"id":20,"value":"rekey"}))
                .send()
                .await?
                .error_for_status()?;
            wait_values(
                &results,
                &[
                    json!({"id":1,"value":"snapshot"}),
                    json!({"id":20,"value":"rekey"}),
                ],
            )
            .await?;
            client
                .post(format!("{url}/api/batch"))
                .json(&json!({"operations":[
                    {"op":"update","table":"items","id":"1","data":{"value":"updated"}},
                    {"op":"insert","table":"items","data":{"id":3,"value":"temporary"}},
                    {"op":"delete","table":"items","id":"3"}
                ]}))
                .send()
                .await?
                .error_for_status()?;
            wait_values(
                &results,
                &[
                    json!({"id":1,"value":"updated"}),
                    json!({"id":20,"value":"rekey"}),
                ],
            )
            .await?;
            let failed = client
                .post(format!("{url}/api/batch"))
                .json(&json!({"operations":[
                    {"op":"insert","table":"items","data":{"id":4,"value":"must-rollback"}},
                    {"op":"insert","table":"items","data":{"id":20,"value":"duplicate"}}
                ]}))
                .send()
                .await?;
            anyhow::ensure!(
                failed.status() == reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                "failed SQL batch returned success"
            );
            let absent = client
                .get(format!("{url}/api/tables/items/4"))
                .send()
                .await?;
            anyhow::ensure!(
                absent.status() == reqwest::StatusCode::NOT_FOUND,
                "failed SQL batch left a committed prefix"
            );
            client
                .delete(format!("{url}/api/tables/items/1"))
                .send()
                .await?
                .error_for_status()?;
            wait_values(&results, &[json!({"id":20,"value":"rekey"})]).await?;
            tokio::time::timeout(DEADLINE, async {
                loop {
                    if handled
                        .iter()
                        .all(|events| !events.lock().expect("result log").is_empty())
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .context("query outputs were not handled")?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = core.shutdown().await;
        result?;
        cleanup?;
        drop(core);
        let Hosted {
            core: restarted,
            results,
            ..
        } = ordinary_graph(&plugins, &path, port, Vec::new()).await?;
        let result = async {
            restarted.start().await?;
            wait_values(&results, &[json!({"id":20,"value":"rekey"})]).await?;
            anyhow::ensure!(
                restarted
                    .get_source_schema_by_name(
                        &drasi_core_types::ComponentName::try_new("source")
                            .expect("fixture component name")
                    )
                    .await?
                    .is_some(),
                "restarted source schema was not available"
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = restarted.shutdown().await;
        result?;
        cleanup?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn file_bootstrap_rest_current_thread_static_and_dynamic() -> Result<()> {
    memory_file_bootstrap_and_rest().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_bootstrap_rest_multi_thread_static_and_dynamic() -> Result<()> {
    memory_file_bootstrap_and_rest().await
}

async fn native_identity_parity() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        for custom in [false, true] {
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("source.db");
            let (sql, keys, initial, route, change, changed, changed_route) = if custom {
                (
                    "CREATE TABLE items(storage INTEGER,id TEXT NOT NULL,value TEXT);
                     INSERT INTO items VALUES(99,'old','snapshot');",
                    vec![TableKeyConfig {
                        table: "items".into(),
                        key_columns: vec!["id".into()],
                    }],
                    json!({"id":"old","value":"snapshot"}),
                    "old",
                    json!({"id":"new","value":"changed"}),
                    json!({"id":"new","value":"changed"}),
                    "new",
                )
            } else {
                (
                    "CREATE TABLE items(rowid TEXT,id INTEGER,value TEXT);
                     INSERT INTO items VALUES('shadowed',1,'snapshot');",
                    Vec::new(),
                    json!({"id":1,"value":"snapshot"}),
                    "1",
                    json!({"_rowid_":11,"id":20,"value":"changed"}),
                    json!({"id":20,"value":"changed"}),
                    "11",
                )
            };
            rusqlite::Connection::open(&path)?.execute_batch(sql)?;
            let port = port()?;
            let graph = ordinary_graph(&plugins, &path, port, keys).await?;
            let result = async {
                graph.core.start().await?;
                tokio::time::timeout(
                    DEADLINE,
                    graph
                        .core
                        .component_by_name(
                            &drasi_core_types::ComponentName::try_new("source")
                                .expect("fixture component name"),
                        )?
                        .wait_started(),
                )
                .await??;
                wait_values(&graph.results, &[initial]).await?;
                let client = reqwest::Client::builder().timeout(DEADLINE).build()?;
                let base = format!("http://127.0.0.1:{port}/api/tables/items");
                client
                    .put(format!("{base}/{route}"))
                    .json(&change)
                    .send()
                    .await?
                    .error_for_status()?;
                wait_values(&graph.results, &[changed]).await?;
                anyhow::ensure!(
                    client.get(format!("{base}/{route}")).send().await?.status()
                        == reqwest::StatusCode::NOT_FOUND,
                    "old SQLite identity survived a rekey"
                );
                client
                    .delete(format!("{base}/{changed_route}"))
                    .send()
                    .await?
                    .error_for_status()?;
                wait_values(&graph.results, &[]).await?;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let cleanup = graph.core.shutdown().await;
            result?;
            cleanup?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn native_identity_current_thread_static_and_dynamic() -> Result<()> {
    native_identity_parity().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_identity_multi_thread_static_and_dynamic() -> Result<()> {
    native_identity_parity().await
}

async fn transaction_graph(
    plugins: &Plugins,
    path: &Path,
    indexes: &Path,
    port: u16,
    mode: TransactionMode,
) -> Result<(Hosted, Vec<Arc<QuerySourceProgress>>)> {
    let names = if mode != TransactionMode::Replay {
        vec!["first", "second"]
    } else {
        vec!["first"]
    };
    let owners = names
        .iter()
        .map(|name| {
            Ok(Arc::new(QuerySourceProgress::new(
                ComponentBatch::GRAPH_ID,
                id(name),
            )?))
        })
        .collect::<Result<Vec<_>>>()?;
    let kind = match mode {
        TransactionMode::Shared => drasi_computation_source_sqlite::SQLITE_SHARED,
        TransactionMode::Replay => drasi_computation_source_sqlite::SQLITE_REPLAY,
        TransactionMode::Volatile => drasi_computation_source_sqlite::SQLITE_TRANSACTIONS,
    };
    let factory = plugins
        .source
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == kind)
        .cloned()
        .context("SQLite replay factory")?;
    let mut config = settings(path);
    config.output = SqliteOutput::Transactions;
    config.replay = (mode != TransactionMode::Volatile).then(|| SqliteReplayConfig {
        max_transactions: size(8),
        max_bytes: size(8 << 20),
    });
    let mut specification =
        factory.specification(id("source"), flat(&config, Some(port), false))?;
    let resource = ResourceId::try_new("progress")?;
    let handle = if mode == TransactionMode::Shared {
        specification
            .dependencies
            .insert("consumer_progress".into(), vec![resource.clone()]);
        // The journal factories require durable progress: the queries'
        // persistent indexes.
        Some(
            ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(ConsumerProgressSet::new(
                    ComponentBatch::GRAPH_ID,
                    id("source"),
                    owners.clone(),
                )?),
            )
            .with_capabilities(ResourceCapabilities::DURABLE),
        )
    } else if mode == TransactionMode::Replay {
        specification
            .dependencies
            .insert("source_progress".into(), vec![resource.clone()]);
        Some(
            ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(QuerySourceProgressResource(owners[0].clone())),
            )
            .with_capabilities(ResourceCapabilities::DURABLE),
        )
    } else {
        None
    };
    let mut builder = ComponentBatch::builder();
    if let Some(handle) = handle {
        builder = builder
            .declare_resource(ResourceSpecification {
                id: resource.clone(),
                role: ResourceRole::Checkpoint,
                ownership: ResourceOwnership::Borrowed,
                binding: "actual-query-progress".into(),
            })?
            .provide_resource(resource, handle)?;
    }
    builder = builder
        .component(
            drasi_lib::computation::v1::ComponentName::try_new("source")
                .expect("fixture component name"),
            specification,
            factory,
        )
        .bind_stream(endpoint("source", "out"), StreamId::try_new("sqlite/out")?);
    let mut results = Vec::new();
    let mut handled = Vec::new();
    for (name, owner) in names.iter().zip(&owners) {
        let live = EdgeDefinition::new(endpoint("source", "out"), endpoint(name, "in"));
        let provider: Arc<dyn ComputationIndexProvider> =
            Arc::new(RocksDbComputationProvider::new(
                indexes.join(name),
                RocksIndexOptions::new(
                    false,
                    false,
                    RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
                ),
            ));
        let query = indexed_query_factory()?.create_component_with_processing_owner(
            id(name),
            json!({
                "query": "MATCH (n:items) RETURN n.id AS id,n.value AS value",
                "stream": format!("{name}/out"), "outboxCapacity": 32,
                "sourceTransactions": {
                    "maxChanges": config.transactions.max_changes,
                    "maxBytes": config.transactions.max_bytes,
                    "maxDurationMs": config.transactions.max_duration_ms,
                },
            }),
            drasi_computation_plugin_sdk::Scope {
                instance_id: INSTANCE.into(),
                graph_id: ComponentBatch::GRAPH_ID.into(),
                generation: 1,
            },
            provider,
            Some(owner.clone()),
        )?;
        results.push(result_reader(&query)?);
        let sink = format!("{name}-sink");
        let events: Events = Arc::default();
        handled.push(events.clone());
        builder = builder
            .transformer(
                drasi_lib::computation::v1::ComponentName::try_new(*name)
                    .expect("fixture component name"),
                Box::new(query),
            )
            .sink(
                drasi_lib::computation::v1::ComponentName::try_new(sink.as_str())
                    .expect("fixture component name"),
                Box::new(Capture {
                    descriptor: ComponentDescriptor::try_new(
                        id(&sink),
                        vec![PortDescriptor::new(
                            PortId::try_new("in")?,
                            PortDirection::Input,
                            QueryChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )?,
                    events,
                }),
            )
            .bind_stream(
                endpoint(name, "out"),
                StreamId::try_new(format!("{name}/out"))?,
            )
            .connect(live.clone(), Box::new(BoundedPipeConfig { capacity: 8 }))
            .relationship_policy(live, RelationshipPolicy::live_only())
            .connect(
                EdgeDefinition::new(endpoint(name, "out"), endpoint(&sink, "in")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            );
    }
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(query_factory())
        .with_id(INSTANCE)
        .with_components(builder.build()?)
        .build()
        .await?;
    Ok((
        Hosted {
            core,
            results,
            handled,
        },
        owners,
    ))
}

async fn persistent_replay(shared: bool) -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.db");
        rusqlite::Connection::open(&path)?
            .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);")?;
        let port = port()?;
        let url = format!("http://127.0.0.1:{port}");
        let client = reqwest::Client::builder().timeout(DEADLINE).build()?;
        let (graph, owners) = transaction_graph(
            &plugins,
            &path,
            &directory.path().join("indexes"),
            port,
            if shared {
                TransactionMode::Shared
            } else {
                TransactionMode::Replay
            },
        )
        .await?;
        let result = async {
            graph.core.start().await?;
            tokio::time::timeout(
                DEADLINE,
                graph
                    .core
                    .component_by_name(
                        &drasi_core_types::ComponentName::try_new("source")
                            .expect("fixture component name"),
                    )?
                    .wait_started(),
            )
            .await??;
            client
                .post(format!("{url}/api/batch"))
                .json(&json!({"operations":[
                    {"op":"insert","table":"items","data":{"id":1,"value":"intermediate"}},
                    {"op":"update","table":"items","id":"1","data":{"value":"final"}},
                    {"op":"insert","table":"items","data":{"id":2,"value":"temporary"}},
                    {"op":"delete","table":"items","id":"2"}
                ]}))
                .send()
                .await?
                .error_for_status()?;
            wait_values(&graph.results, &[json!({"id":1,"value":"final"})]).await?;
            tokio::time::timeout(DEADLINE, async {
                loop {
                    if graph
                        .handled
                        .iter()
                        .all(|events| events.lock().expect("result log").len() == 1)
                    {
                        return Ok::<_, anyhow::Error>(());
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await??;
            for owner in &owners {
                let progress = owner.snapshot();
                anyhow::ensure!(
                    progress.persistent,
                    "native replay lost persistent ownership"
                );
                let position = progress
                    .checkpoints
                    .get(&SourceProgressKey::Source(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000004d",
                        )
                        .expect("fixture UUID"),
                    ))
                    .context("SQLite handled checkpoint")?;
                anyhow::ensure!(
                    position.sequence == 1 && position.source_position.is_some(),
                    "transaction progress was not committed once"
                );
            }
            let failed = client
                .post(format!("{url}/api/batch"))
                .json(&json!({"operations":[
                    {"op":"insert","table":"items","data":{"id":3,"value":"rollback"}},
                    {"op":"insert","table":"items","data":{"id":1,"value":"duplicate"}}
                ]}))
                .send()
                .await?;
            anyhow::ensure!(
                failed.status() == reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                "failed transaction was acknowledged"
            );
            anyhow::ensure!(
                client
                    .get(format!("{url}/api/tables/items/3"))
                    .send()
                    .await?
                    .status()
                    == reqwest::StatusCode::NOT_FOUND,
                "failed whole transaction left a prefix"
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = graph.core.shutdown().await;
        result?;
        cleanup.with_context(|| {
            format!("SQLite replay shutdown (shared={shared}, dynamic={dynamic})")
        })?;
        drop(graph);
        let (restarted, _) = transaction_graph(
            &plugins,
            &path,
            &directory.path().join("indexes"),
            port,
            if shared {
                TransactionMode::Shared
            } else {
                TransactionMode::Replay
            },
        )
        .await?;
        let result = async {
            restarted.core.start().await?;
            tokio::time::timeout(
                DEADLINE,
                restarted
                    .core
                    .component_by_name(
                        &drasi_core_types::ComponentName::try_new("source")
                            .expect("fixture component name"),
                    )?
                    .wait_started(),
            )
            .await??;
            wait_values(&restarted.results, &[json!({"id":1,"value":"final"})]).await?;
            client
                .delete(format!("{url}/api/tables/items/1"))
                .send()
                .await?
                .error_for_status()?;
            wait_values(&restarted.results, &[]).await?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = restarted.core.shutdown().await;
        result?;
        cleanup?;
        drop(restarted);
        erase_journal_and_reuse_file(&plugins, &path).await?;
    }
    Ok(())
}

fn journal_tables(path: &Path) -> Result<usize> {
    Ok(rusqlite::Connection::open(path)?.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name LIKE '\\_\\_drasi\\_native\\_%' ESCAPE '\\'",
        [],
        |row| row.get(0),
    )?)
}

/// SQ-03. Removing a journal source with erase drops exactly its journal
/// tables, a second erase succeeds, and a source without a journal can then
/// start on the same file.
async fn erase_journal_and_reuse_file(plugins: &Plugins, path: &Path) -> Result<()> {
    anyhow::ensure!(journal_tables(path)? > 0, "replay created no journal");
    let factory = plugins
        .source
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_computation_source_sqlite::SQLITE_SHARED
        })
        .context("SQLite shared factory")?;
    let mut config = settings(path);
    config.output = SqliteOutput::Transactions;
    config.replay = Some(SqliteReplayConfig {
        max_transactions: size(8),
        max_bytes: size(8 << 20),
    });
    let consumers = Arc::new(ConsumerProgressSet::new(
        ComponentBatch::GRAPH_ID,
        id("source"),
        vec![Arc::new(QuerySourceProgress::new(
            ComponentBatch::GRAPH_ID,
            id("first"),
        )?)],
    )?);
    let mut source = factory.create_component_with_consumer_progress(
        id("source"),
        flat(&config, None, false),
        drasi_computation_plugin_sdk::Scope {
            instance_id: INSTANCE.into(),
            graph_id: ComponentBatch::GRAPH_ID.into(),
            generation: 1,
        },
        consumers,
    )?;
    source.initialize(&crate::hooks::initialize_ctx()).await?;
    tokio::time::timeout(DEADLINE, source.dispose(&crate::hooks::erase_ctx())).await??;
    anyhow::ensure!(journal_tables(path)? == 0, "erase left journal tables");
    anyhow::ensure!(
        rusqlite::Connection::open(path)?.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='items'",
            [],
            |row| row.get::<_, i64>(0)
        )? == 1,
        "erase touched a user table"
    );
    let mut retry = factory.create_component_with_consumer_progress(
        id("source"),
        flat(&config, None, false),
        drasi_computation_plugin_sdk::Scope {
            instance_id: INSTANCE.into(),
            graph_id: ComponentBatch::GRAPH_ID.into(),
            generation: 2,
        },
        Arc::new(ConsumerProgressSet::new(
            ComponentBatch::GRAPH_ID,
            id("source"),
            vec![Arc::new(QuerySourceProgress::new(
                ComponentBatch::GRAPH_ID,
                id("first"),
            )?)],
        )?),
    )?;
    retry.initialize(&crate::hooks::initialize_ctx()).await?;
    tokio::time::timeout(DEADLINE, retry.dispose(&crate::hooks::erase_ctx())).await??;
    let changes = plugins
        .source
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_computation_source_sqlite::SQLITE_CHANGES
        })
        .context("SQLite changes factory")?;
    let mut reuse = changes.create_component(id("source"), flat(&settings(path), None, false))?;
    reuse.initialize(&crate::hooks::initialize_ctx()).await?;
    tokio::time::timeout(DEADLINE, reuse.start(&crate::hooks::start_ctx()))
        .await?
        .context("a source without a journal must start on the erased file")?;
    tokio::time::timeout(DEADLINE, reuse.stop(&crate::hooks::stop_ctx())).await??;
    Ok(())
}

/// SQ-02, SQ-05 and SQ-08 through the static and loaded library: in-memory
/// refusal and initSql, bearer authentication, body limits, /api/sql and
/// pause gating with Retry-After.
async fn loaded_security_pause_and_memory() -> Result<()> {
    const TOKEN: &str = "native-sqlite-test-token";
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let factory = plugins
            .source
            .factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref()
                    == drasi_computation_source_sqlite::SQLITE_CHANGES
            })
            .context("SQLite changes factory")?;
        let error = match factory.create_component(id("source"), json!({"stream":"sqlite/out"})) {
            Ok(_) => anyhow::bail!("in-memory source without initSql was accepted"),
            Err(error) => format!("{error:#}"),
        };
        anyhow::ensure!(error.contains("initSql or sqlApi"), "{error}");
        // The Host checks field types first: a literal null path is refused
        // as a type error before the plugin sees it.
        anyhow::ensure!(
            factory
                .create_component(id("source"), json!({"stream":"sqlite/out","path":null}))
                .is_err(),
            "null path was accepted"
        );
        anyhow::ensure!(
            factory
                .create_component(
                    id("source"),
                    json!({"stream":"sqlite/out","path":"a.db","restApi":true,"restHost":"0.0.0.0"}),
                )
                .is_err(),
            "unauthenticated non-loopback REST was accepted"
        );
        let port = port()?;
        let url = format!("http://127.0.0.1:{port}");
        let client = reqwest::Client::builder().timeout(DEADLINE).build()?;
        let mut source = factory.create_component(
            id("source"),
            json!({
                "stream":"sqlite/out",
                "initSql":"CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL)",
                "restApi":true,"restPort":port,"authToken":TOKEN,"sqlApi":true,
                "maxRequestBytes":512,
            }),
        )?;
        source.initialize(&crate::hooks::initialize_ctx()).await?;
        tokio::time::timeout(DEADLINE, source.start(&crate::hooks::start_ctx())).await??;
        let result = async {
            let insert = |id: i64, token: Option<&str>| {
                let mut request = client
                    .post(format!("{url}/api/tables/items"))
                    .json(&json!({"id":id,"value":"memory"}));
                if let Some(token) = token {
                    request = request.bearer_auth(token);
                }
                request.send()
            };
            anyhow::ensure!(
                insert(1, None).await?.status() == reqwest::StatusCode::UNAUTHORIZED,
                "unauthenticated write accepted"
            );
            insert(1, Some(TOKEN)).await?.error_for_status()?;
            anyhow::ensure!(
                tokio::time::timeout(DEADLINE, source.next())
                    .await??
                    .is_some(),
                "authenticated write produced no output"
            );
            let large = client
                .post(format!("{url}/api/tables/items"))
                .bearer_auth(TOKEN)
                .json(&json!({"id":9,"value":"x".repeat(2048)}))
                .send()
                .await?;
            anyhow::ensure!(
                large.status() == reqwest::StatusCode::PAYLOAD_TOO_LARGE,
                "oversized body was not refused: {}",
                large.status()
            );
            let rows: Value = client
                .post(format!("{url}/api/sql"))
                .bearer_auth(TOKEN)
                .json(&json!({"query":{"sql":"SELECT count(*) AS n FROM items"}}))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            anyhow::ensure!(rows == json!({"rows":[{"n":1}]}), "/api/sql read {rows}");
            let denied = client
                .post(format!("{url}/api/sql"))
                .bearer_auth(TOKEN)
                .json(&json!({"execute":[{"sql":"DROP TABLE items"}]}))
                .send()
                .await?;
            anyhow::ensure!(
                denied.status() == reqwest::StatusCode::BAD_REQUEST,
                "DROP TABLE passed the authorizer"
            );
            tokio::time::timeout(DEADLINE, source.pause(&crate::hooks::pause_ctx())).await??;
            let paused = insert(2, Some(TOKEN)).await?;
            anyhow::ensure!(
                paused.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE
                    && paused.headers().contains_key("retry-after"),
                "paused write was not refused with Retry-After: {}",
                paused.status()
            );
            tokio::time::timeout(DEADLINE, source.resume(&crate::hooks::resume_ctx())).await??;
            insert(2, Some(TOKEN)).await?.error_for_status()?;
            anyhow::ensure!(
                tokio::time::timeout(DEADLINE, source.next())
                    .await??
                    .is_some(),
                "resumed write produced no output"
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let stopped = tokio::time::timeout(DEADLINE, source.stop(&crate::hooks::stop_ctx())).await;
        result.with_context(|| format!("dynamic={dynamic}"))?;
        stopped??;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn security_pause_and_memory_current_thread_static_and_dynamic() -> Result<()> {
    loaded_security_pause_and_memory().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn security_pause_and_memory_multi_thread_static_and_dynamic() -> Result<()> {
    loaded_security_pause_and_memory().await
}

#[tokio::test(flavor = "current_thread")]
async fn persistent_single_current_thread_static_and_dynamic() -> Result<()> {
    persistent_replay(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_single_multi_thread_static_and_dynamic() -> Result<()> {
    persistent_replay(false).await
}

#[tokio::test(flavor = "current_thread")]
async fn persistent_shared_current_thread_static_and_dynamic() -> Result<()> {
    persistent_replay(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_shared_multi_thread_static_and_dynamic() -> Result<()> {
    persistent_replay(true).await
}

async fn shared_stop_drains_accepted_sql() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.db");
        rusqlite::Connection::open(&path)?
            .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);")?;
        let port = port()?;
        let address = format!("127.0.0.1:{port}");
        let (graph, _) = transaction_graph(
            &plugins,
            &path,
            &directory.path().join("indexes"),
            port,
            TransactionMode::Shared,
        )
        .await?;
        let result = async {
            graph.core.start().await?;
            tokio::time::timeout(DEADLINE, graph.core.component_by_name(&drasi_core_types::ComponentName::try_new("source").expect("fixture component name"))?.wait_started()).await??;
            let mut request = tokio::net::TcpStream::connect(&address).await?;
            let body = r#"{"id":1,"value":"accepted-during-stop"}"#;
            request.write_all(format!(
                "POST /api/tables/items HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n",
                body.len(),
            ).as_bytes()).await?;
            let mut interim = [0; 25];
            tokio::time::timeout(DEADLINE, request.read_exact(&mut interim)).await??;
            anyhow::ensure!(&interim == b"HTTP/1.1 100 Continue\r\n\r\n", "request was not accepted");
            let control = graph.core.computation_control()?;
            let revision = control.desired_snapshot().revision;
            let complete_request = async {
                let mut observed = control.subscribe_observed();
                tokio::time::timeout(DEADLINE, observed.wait_for(|state| {
                    state.components.get(&id("source")).is_some_and(|source| {
                        source.lifecycle == ComponentLifecycle::Stopping
                    })
                })).await.context("native source never entered stop")??;
                tokio::task::yield_now().await;
                request.write_all(body.as_bytes()).await?;
                let mut response = Vec::new();
                tokio::time::timeout(DEADLINE, request.read_to_end(&mut response)).await??;
                let response = String::from_utf8(response)?;
                anyhow::ensure!(response.starts_with("HTTP/1.1 200 OK"),
                    "progress retirement broke accepted SQL: {response}");
                Ok::<_, anyhow::Error>(())
            };
            let (stop, request) = tokio::join!(
                control.stop_components(revision, GraphSelection::Exact(vec![id("source")])),
                complete_request,
            );
            request?;
            let stop = stop?;
            anyhow::ensure!(stop.summary == OperationSummary::Completed, "native source stop failed: {stop:?}");
            let start = control.start_components(revision, GraphSelection::Exact(vec![id("source")])).await?;
            anyhow::ensure!(start.summary == OperationSummary::Completed, "native source restart failed: {start:?}");
            wait_values(&graph.results, &[json!({"id":1,"value":"accepted-during-stop"})]).await?;
            Ok::<_, anyhow::Error>(())
        }.await;
        let cleanup = graph.core.shutdown().await;
        result?;
        cleanup?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn persistent_shared_stop_drains_sql_current_thread() -> Result<()> {
    shared_stop_drains_accepted_sql().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_shared_stop_drains_sql_multi_thread() -> Result<()> {
    shared_stop_drains_accepted_sql().await
}

async fn volatile_transactions() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.db");
        rusqlite::Connection::open(&path)?
            .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);")?;
        let port = port()?;
        let (graph, owners) = transaction_graph(
            &plugins,
            &path,
            &directory.path().join("indexes"),
            port,
            TransactionMode::Volatile,
        )
        .await?;
        let result = async {
            graph.core.start().await?;
            tokio::time::timeout(
                DEADLINE,
                graph
                    .core
                    .component_by_name(
                        &drasi_core_types::ComponentName::try_new("source")
                            .expect("fixture component name"),
                    )?
                    .wait_started(),
            )
            .await??;
            let client = reqwest::Client::builder().timeout(DEADLINE).build()?;
            client
                .post(format!("http://127.0.0.1:{port}/api/batch"))
                .json(&json!({"operations":[
                    {"op":"insert","table":"items","data":{"id":1,"value":"prefix"}},
                    {"op":"update","table":"items","id":"1","data":{"value":"committed"}},
                    {"op":"insert","table":"items","data":{"id":2,"value":"temporary"}},
                    {"op":"delete","table":"items","id":"2"}
                ]}))
                .send()
                .await?
                .error_for_status()?;
            wait_values(&graph.results, &[json!({"id":1,"value":"committed"})]).await?;
            tokio::time::timeout(DEADLINE, async {
                loop {
                    if graph
                        .handled
                        .iter()
                        .all(|events| events.lock().expect("result log").len() == 1)
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .context("whole transaction output was not handled")?;
            for owner in &owners {
                anyhow::ensure!(
                    owner.snapshot().persistent,
                    "complete transaction queries require their actual atomic storage"
                );
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = graph.core.shutdown().await;
        result?;
        cleanup?;
        let journals: i64 = rusqlite::Connection::open(&path)?.query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name LIKE '__drasi_%'",
            [],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            journals == 0,
            "volatile transaction source created a recovery journal"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn volatile_transactions_current_thread_static_and_dynamic() -> Result<()> {
    volatile_transactions().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn volatile_transactions_multi_thread_static_and_dynamic() -> Result<()> {
    volatile_transactions().await
}

async fn cancelled_rest_cleanup() -> Result<()> {
    for (dynamic, cancel) in [(false, false), (true, false), (false, true), (true, true)] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.db");
        rusqlite::Connection::open(&path)?
            .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);")?;
        let mut config = settings(&path);
        config.shutdown_timeout_ms = millis(80);
        let port = port()?;
        let address = format!("127.0.0.1:{port}");
        let factory = plugins
            .source
            .factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref()
                    == drasi_computation_source_sqlite::SQLITE_CHANGES
            })
            .context("SQLite changes factory")?;
        let mut source =
            factory.create_component(id("source"), flat(&config, Some(port), false))?;
        source.initialize(&crate::hooks::initialize_ctx()).await?;
        source.start(&crate::hooks::start_ctx()).await?;
        let mut request = tokio::net::TcpStream::connect(&address).await?;
        let body = r#"{"id":1,"value":"accepted"}"#;
        request.write_all(format!(
            "POST /api/tables/items HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n",
            body.len(),
        ).as_bytes()).await?;
        let mut interim = [0; 25];
        tokio::time::timeout(DEADLINE, request.read_exact(&mut interim)).await??;
        anyhow::ensure!(
            &interim == b"HTTP/1.1 100 Continue\r\n\r\n",
            "request was not accepted"
        );
        if cancel {
            anyhow::ensure!(
                tokio::time::timeout(
                    Duration::from_millis(20),
                    source.stop(&crate::hooks::stop_ctx())
                )
                .await
                .is_err(),
                "in-flight native stop completed without draining the request"
            );
        } else {
            let start = tokio::time::Instant::now();
            source
                .stop(&crate::hooks::stop_ctx())
                .await
                .expect_err("unfinished request must retain cleanup");
            anyhow::ensure!(
                start.elapsed() >= Duration::from_millis(80),
                "cleanup returned before its deadline"
            );
        }
        anyhow::ensure!(
            source.start(&crate::hooks::start_ctx()).await.is_err(),
            "failed/cancelled cleanup permitted replacement"
        );
        request.write_all(body.as_bytes()).await?;
        let mut response = Vec::new();
        tokio::time::timeout(DEADLINE, request.read_to_end(&mut response)).await??;
        let response = String::from_utf8(response)?;
        anyhow::ensure!(
            response.starts_with("HTTP/1.1 200 OK"),
            "accepted native REST request failed: {response}"
        );
        source.stop(&crate::hooks::stop_ctx()).await?;
        let released = tokio::net::TcpListener::bind(&address).await?;
        drop(released);
        source.start(&crate::hooks::start_ctx()).await?;
        let rows: Value = reqwest::Client::builder()
            .timeout(DEADLINE)
            .build()?
            .get(format!("http://{address}/api/tables/items"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        anyhow::ensure!(
            rows == json!([{"id":1,"value":"accepted"}]),
            "accepted SQL was lost after cleanup/restart"
        );
        source.stop(&crate::hooks::stop_ctx()).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn rest_cleanup_current_thread_static_and_dynamic() -> Result<()> {
    cancelled_rest_cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rest_cleanup_multi_thread_static_and_dynamic() -> Result<()> {
    cancelled_rest_cleanup().await
}

async fn native_schema_reader_lifecycle() -> Result<()> {
    use drasi_computation_plugin_sdk::{NativeComponent, NativeSource};
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    rusqlite::Connection::open(&path)?
        .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);")?;
    let mut source = drasi_computation_source_sqlite::SqliteSource::new(
        id("source"),
        StreamId::try_new("sqlite/out")?,
        settings(&path),
    )?;
    let reader = source
        .source_schema_reader()
        .context("native schema reader")?;
    anyhow::ensure!(
        reader.describe_schema().await.is_err(),
        "schema read opened an unstarted source"
    );
    source.start(&mut crate::hooks::sdk::start_ctx()).await?;
    anyhow::ensure!(
        Arc::ptr_eq(
            &reader,
            &source.source_schema_reader().context("schema reader")?
        ),
        "native getter replaced its captured reader"
    );
    let schema = {
        let next = source.next();
        tokio::pin!(next);
        tokio::time::timeout(DEADLINE, async {
            tokio::select! {
                result = &mut next => anyhow::bail!("empty source unexpectedly produced data: {result:?}"),
                schema = reader.describe_schema() => schema,
            }
        }).await??.context("actual schema")?
    };
    anyhow::ensure!(
        schema.nodes.len() == 1 && schema.nodes[0].label == "items",
        "native schema is not actual table metadata"
    );
    let sql = source.handle();
    let (entered, started) = tokio::sync::oneshot::channel();
    let (hold, held) = tokio::sync::oneshot::channel::<()>();
    let transaction = tokio::spawn(async move {
        sql.transaction(|transaction| async move {
            transaction
                .execute("INSERT INTO items VALUES(1,'must-rollback')")
                .await?;
            entered
                .send(())
                .map_err(|_| anyhow::anyhow!("schema test owner dropped"))?;
            held.await?;
            Ok(())
        })
        .await
    });
    started.await?;
    let pending = reader.describe_schema();
    tokio::pin!(pending);
    anyhow::ensure!(
        tokio::time::timeout(Duration::from_millis(20), &mut pending)
            .await
            .is_err(),
        "ordinary metadata entered an active transaction"
    );
    source.stop(&crate::hooks::sdk::stop_ctx()).await?;
    anyhow::ensure!(
        transaction.await?.is_err(),
        "source stop did not abort its active SQL scope"
    );
    drop(hold);
    anyhow::ensure!(
        reader.describe_schema().await.is_err(),
        "stopped schema reader stayed active"
    );
    source.start(&mut crate::hooks::sdk::start_ctx()).await?;
    anyhow::ensure!(
        pending.await.is_err(),
        "old schema request silently moved to a replacement worker"
    );
    anyhow::ensure!(
        reader.describe_schema().await? == Some(schema),
        "fresh schema generation was not activated"
    );
    source.stop(&crate::hooks::sdk::stop_ctx()).await?;
    drop(source);
    anyhow::ensure!(
        reader.describe_schema().await.is_err(),
        "schema reader outlived source retirement"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn native_schema_reader_current_thread() -> Result<()> {
    native_schema_reader_lifecycle().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_schema_reader_multi_thread() -> Result<()> {
    native_schema_reader_lifecycle().await
}

#[test]
fn factory_modes_are_explicit_and_constructors_do_not_open_sqlite() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("not-opened.db");
        for factory in plugins.source.factories() {
            let name = factory.metadata().implementation.name.as_ref();
            let mut config = settings(&path);
            if name != drasi_computation_source_sqlite::SQLITE_CHANGES {
                config.output = SqliteOutput::Transactions;
            }
            if name == drasi_computation_source_sqlite::SQLITE_REPLAY
                || name == drasi_computation_source_sqlite::SQLITE_SHARED
            {
                config.replay = Some(SqliteReplayConfig {
                    max_transactions: size(4),
                    max_bytes: size(4 << 20),
                });
                anyhow::ensure!(
                    factory
                        .create_component(id("source"), flat(&config, None, false))
                        .is_err(),
                    "replay factory accepted absent progress"
                );
            } else {
                let component =
                    factory.create_component(id("source"), flat(&config, None, false))?;
                drop(component);
                // The factory fixes the mode: legacy nested or mode fields of
                // another factory are rejected, never reinterpreted.
                for foreign in [
                    json!({"stream":"sqlite/out","settings":config}),
                    {
                        let mut value = flat(&config, None, false);
                        value["output"] = json!("changes");
                        value
                    },
                    {
                        let mut value = flat(&config, None, false);
                        value["coordinatedSnapshot"] = json!(false);
                        value
                    },
                ] {
                    anyhow::ensure!(
                        factory.create_component(id("source"), foreign).is_err(),
                        "factory accepted a foreign configuration field"
                    );
                }
            }
            anyhow::ensure!(!path.exists(), "constructor opened SQLite");
        }
    }
    Ok(())
}
