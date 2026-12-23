// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Static and dynamically loaded SQLite source/bootstrap qualification.

use anyhow::{Context, Result};
use drasi_core::graph::{InMemoryStateStore, StateStore};
use drasi_host_sdk::plugins::{self, PluginLibrary};
use drasi_lib::{graph::*, DrasiLib};
use drasi_plugin_sdk::testing::network::free_port;
use drasi_source_sqlite::{SqliteConfig, SqliteOutput, SqliteReplayConfig, TableKey};
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};
use serde_json::{json, Value};
use std::{
    num::{NonZeroU64, NonZeroUsize},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const INSTANCE: &str = "plugin-sqlite-components";
const DEADLINE: Duration = Duration::from_secs(10);

mod coordinated;
mod orphans;

type Events = Arc<Mutex<Vec<ChangeEnvelope>>>;
struct Capture {
    descriptor: ComponentDescriptor,
    events: Events,
}
#[async_trait::async_trait]
impl Component for Capture {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait::async_trait]
impl Reaction for Capture {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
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
}

fn id(value: &str) -> ComponentId {
    let uuid = match value {
        "source" => "00000000-0000-0000-0000-00000000004d",
        "provider" => "00000000-0000-0000-0000-00000000004e",
        "first" => "00000000-0000-0000-0000-000000000081",
        "second" => "00000000-0000-0000-0000-000000000082",
        "third" => "00000000-0000-0000-0000-000000000083",
        "first-reaction" => "00000000-0000-0000-0000-000000000181",
        "second-reaction" => "00000000-0000-0000-0000-000000000182",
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
        if let Some(limit) = replay.stopped_history_limit_bytes {
            value["stoppedHistoryLimitBytes"] = json!(limit);
        }
        value["coordinatedSnapshot"] = json!(coordinated);
    }
    if let Some(port) = port {
        value["restApi"] = json!(true);
        value["restPort"] = json!(port);
    }
    value
}

fn load(package: &str) -> Result<Arc<PluginLibrary>> {
    let directory = match std::env::var_os("DRASI_PLUGIN_DIR") {
        Some(path) => PathBuf::from(path),
        // The staged libraries in the target directory, whichever profile
        // built this test (`make` uses `test-host-base`).
        None => std::env::current_exe()?
            .ancestors()
            .nth(3)
            .context("target directory")?
            .join("debug/plugins"),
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
    plugins::load(library).map_err(anyhow::Error::from)
}

struct Plugins {
    source: Arc<PluginLibrary>,
    bootstrap: Arc<PluginLibrary>,
}
fn plugins(dynamic: bool) -> Result<Plugins> {
    let plugins = if dynamic {
        Plugins {
            source: load("drasi-source-sqlite")?,
            bootstrap: load("drasi-bootstrap-provider-sqlite")?,
        }
    } else {
        Plugins {
            source: PluginLibrary::from_definition(drasi_source_sqlite::plugin()?)?,
            bootstrap: PluginLibrary::from_definition(drasi_bootstrap_provider_sqlite::plugin()?)?,
        }
    };
    anyhow::ensure!(
        plugins.source.factories().len() == 3,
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
fn query_plugin() -> Result<Arc<PluginLibrary>> {
    static PLUGIN: std::sync::OnceLock<Arc<PluginLibrary>> = std::sync::OnceLock::new();
    if let Some(plugin) = PLUGIN.get() {
        return Ok(plugin.clone());
    }
    let plugin = PluginLibrary::from_definition(drasi_continuous_model_query::plugin()?)?;
    Ok(PLUGIN.get_or_init(|| plugin).clone())
}

/// The query plugin's query factory.
fn query_factory() -> Arc<dyn ComponentFactory> {
    query_plugin()
        .and_then(|plugin| plugin.query_factory())
        .expect("query factory")
}

/// The query plugin's indexed query factory.
fn indexed_query_factory() -> Result<Arc<plugins::PluginComponentFactory>> {
    query_plugin()?
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_continuous_model_query::QUERY_KIND
        })
        .cloned()
        .context("indexed query factory")
}

fn result_reader(query: &plugins::PluginComponentProxy) -> Result<Results> {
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

async fn plain_graph(
    plugins: &Plugins,
    path: &Path,
    port: u16,
    keys: Vec<TableKey>,
) -> Result<Hosted> {
    let factory = plugins
        .source
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_source_sqlite::SQLITE_CHANGES_KIND
        })
        .context("SQLite changes factory")?;
    let mut config = settings(path);
    config.table_keys = keys.clone();
    let source = factory.create_component(id("source"), flat(&config, Some(port), false))?;
    let mut builder = ComponentBatch::builder()
        .source(
            drasi_lib::graph::ComponentName::try_new("source").expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(endpoint("source", "out"), StreamId::try_new("sqlite/out")?);
    let mut results = Vec::new();
    let mut handled = Vec::new();
    for name in ["first", "second"] {
        let bootstrap = plugins.bootstrap.bootstrap_factories().iter().find(|factory| {
            factory.metadata().implementation.name.as_ref() == drasi_bootstrap_provider_sqlite::SQLITE_SNAPSHOT_KIND
        }).context("SQLite file bootstrap")?.create_provider(
            id(name),
            json!({
                "path":path,"tables":["items"],
                "tableKeys":keys.iter().map(|key| json!({"table":key.table,"keyColumns":key.key_columns})).collect::<Vec<_>>(),
                "maxTables":8,"maxBytes":1048576,
                "maxDurationMs":5000,"outputCapacity":2,"shutdownTimeoutMs":5000,
            }),
            Some(drasi_plugin_sdk::wire::Scope {
                instance_id: INSTANCE.into(), graph_id: ComponentBatch::GRAPH_ID.into(), generation: 1,
            }),
            None,
            drasi_plugin_sdk::BootstrapSession::new(
                Some(drasi_plugin_sdk::ServedSource {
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
            drasi_plugin_sdk::wire::Scope {
                instance_id: INSTANCE.into(),
                graph_id: ComponentBatch::GRAPH_ID.into(),
                generation: 1,
            },
            Arc::new(InMemoryStateStore),
        )?;
        query.bind_bootstrap_provider(Arc::new(plugins::PluginBootstrapResource(bootstrap)))?;
        results.push(result_reader(&query)?);
        let reaction = format!("{name}-reaction");
        let events: Events = Arc::default();
        let capture = Capture {
            descriptor: ComponentDescriptor::try_new(
                id(&reaction),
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
            .continuous_model(
                drasi_lib::graph::ComponentName::try_new(name).expect("fixture component name"),
                Box::new(query),
            )
            .reaction(
                drasi_lib::graph::ComponentName::try_new(reaction.as_str())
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
                EdgeDefinition::new(endpoint(name, "out"), endpoint(&reaction, "in")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            );
    }
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_component_factories(crate::management_support::query_factories(query_factory())?)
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
        let port = free_port();
        let source = plugins
            .source
            .factories()
            .iter()
            .find(|f| {
                f.metadata().implementation.name.as_ref()
                    == drasi_source_sqlite::SQLITE_CHANGES_KIND
            })
            .context("SQLite changes factory")?
            .clone();
        let factory = plugins
            .bootstrap
            .bootstrap_factories()
            .iter()
            .find(|f| {
                f.metadata().implementation.name.as_ref()
                    == drasi_bootstrap_provider_sqlite::SQLITE_SNAPSHOT_KIND
            })
            .context("SQLite file snapshot factory")?
            .clone();
        let provider = Arc::new(plugins::PluginBootstrapNodeFactory::new(factory));
        let seed_edge = EdgeDefinition::new(
            endpoint("provider", "snapshot"),
            endpoint("source", "bootstrap"),
        );
        let batch = ComponentBatch::builder()
            .component(ComponentName::try_new("source")?, source.specification(id("source"), flat(&settings(&path), Some(port), false))?, source)
            .component(ComponentName::try_new("provider")?, provider.specification_from_config(id("provider"), json!({"path":path,"tables":["items"],"outputCapacity":1,"maxDurationMs":10000}).into())?, provider)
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
                core.graph_control()?
                    .component_handle_by_id(&id(component))?
                    .wait_started()
                    .await?;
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
            let client = drasi_http_common::client::builder()?
                .timeout(DEADLINE)
                .build()?;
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
            let observed = core.graph_control()?.observed();
            assert_eq!(
                observed.relationships.keys().collect::<Vec<_>>(),
                [&seed_edge]
            );
            core.graph_control()?
                .component_handle_by_id(&id("provider"))?
                .stop()
                .await?;
            assert!(matches!(
                stalled.next_batch().await,
                Err(OutputReadError::Retired)
            ));
            Ok::<_, anyhow::Error>(())
        })
        .await;
        let cleanup = core.shutdown().await.result;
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
        let port = free_port();
        let url = format!("http://127.0.0.1:{port}");
        let client = drasi_http_common::client::builder()?
            .timeout(DEADLINE)
            .build()?;
        let Hosted {
            core,
            results,
            handled,
        } = plain_graph(&plugins, &path, port, Vec::new()).await?;
        let result = async {
            core.start().await?;
            for name in [
                "first",
                "second",
                "source",
                "first-reaction",
                "second-reaction",
            ] {
                let component_name =
                    drasi_core_types::ComponentName::try_new(name).expect("fixture component name");
                tokio::time::timeout(
                    DEADLINE,
                    core.graph_control()?
                        .component_handle_by_name(&component_name)?
                        .wait_started(),
                )
                .await
                .with_context(|| {
                    format!(
                        "SQLite {name} startup (dynamic={dynamic}): {:?}",
                        core.graph_control().map(|control| {
                            control
                                .component_handle_by_name(&component_name)
                                .map(|component| component.observed())
                        })
                    )
                })??;
            }
            wait_values(&results, &[json!({"id":1,"value":"snapshot"})]).await?;
            let schema = core
                .component_schema("source")
                .await?
                .context("public source schema")?;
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
            let merged = core.graph().await?.schema;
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
                "SQLite was omitted from public graph schema"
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
        let cleanup = core.shutdown().await.result;
        result?;
        cleanup?;
        drop(core);
        let Hosted {
            core: restarted,
            results,
            ..
        } = plain_graph(&plugins, &path, port, Vec::new()).await?;
        let result = async {
            restarted.start().await?;
            wait_values(&results, &[json!({"id":20,"value":"rekey"})]).await?;
            anyhow::ensure!(
                restarted.component_schema("source").await?.is_some(),
                "restarted source schema was not available"
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = restarted.shutdown().await.result;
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

async fn identity_parity() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        for custom in [false, true] {
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("source.db");
            let (sql, keys, initial, route, change, changed, changed_route) = if custom {
                (
                    "CREATE TABLE items(storage INTEGER,id TEXT NOT NULL,value TEXT);
                     INSERT INTO items VALUES(99,'old','snapshot');",
                    vec![TableKey {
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
            let port = free_port();
            let graph = plain_graph(&plugins, &path, port, keys).await?;
            let result = async {
                graph.core.start().await?;
                tokio::time::timeout(
                    DEADLINE,
                    graph
                        .core
                        .graph_control()?
                        .component_handle_by_name(
                            &drasi_core_types::ComponentName::try_new("source")
                                .expect("fixture component name"),
                        )?
                        .wait_started(),
                )
                .await??;
                wait_values(&graph.results, &[initial]).await?;
                let client = drasi_http_common::client::builder()?
                    .timeout(DEADLINE)
                    .build()?;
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
            let cleanup = graph.core.shutdown().await.result;
            result?;
            cleanup?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn identity_current_thread_static_and_dynamic() -> Result<()> {
    identity_parity().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn identity_multi_thread_static_and_dynamic() -> Result<()> {
    identity_parity().await
}

async fn transaction_graph(
    plugins: &Plugins,
    path: &Path,
    indexes: &Path,
    port: u16,
    mode: TransactionMode,
) -> Result<(Hosted, Vec<Arc<QuerySourceProgress>>)> {
    let names = if mode == TransactionMode::Volatile {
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
        TransactionMode::Replay => drasi_source_sqlite::SQLITE_REPLAY_TRANSACTIONS_KIND,
        TransactionMode::Volatile => drasi_source_sqlite::SQLITE_TRANSACTIONS_KIND,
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
        stopped_history_limit_bytes: None,
    });
    let mut specification =
        factory.specification(id("source"), flat(&config, Some(port), false))?;
    let mut builder = ComponentBatch::builder();
    // The journal kind requires persistent progress: the source keeps its
    // port view, with its output's incarnation, in RocksDB.
    if mode == TransactionMode::Replay {
        let view = ResourceId::try_new("view")?;
        builder = builder
            .declare_resource(ResourceSpecification {
                id: view.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: "view".into(),
            })?
            .provide_resource(
                view.clone(),
                QueryStateStoreResource::handle(
                    ResourcePurpose::StateStore,
                    Arc::new(RocksDbGraphStateStore::new(
                        indexes.join("source-view"),
                        RocksIndexOptions::new(
                            false,
                            false,
                            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
                        ),
                    )),
                ),
            )?;
        specification
            .dependencies
            .insert("source_progress".into(), vec![view]);
    }
    builder = builder
        .component(
            drasi_lib::graph::ComponentName::try_new("source").expect("fixture component name"),
            specification,
            factory,
        )
        .bind_stream(endpoint("source", "out"), StreamId::try_new("sqlite/out")?);
    // A volatile source numbers its transactions again in each process: its
    // persistent queries read it through a persistent lossless channel,
    // which restarts them (5.5, M1.a).
    let journal = ResourceId::try_new("journal")?;
    let channel = if mode == TransactionMode::Volatile {
        let provider = RocksDbGraphStateStore::new(
            indexes.join("journal"),
            RocksIndexOptions::new(
                false,
                false,
                RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
            ),
        );
        let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1 << 20).context("codec bound")?);
        codec.register_schema(GraphChangeCodec::schema())?;
        let channel = QosChannel::persistent(
            QosChannelDefinition {
                stream: StreamId::try_new("sqlite/out")?,
                capacity: NonZeroUsize::new(8).context("channel capacity")?,
                durable: true,
                retention: RetentionPolicy::Backpressure,
            },
            provider
                .create_indexes(
                    ComponentBatch::GRAPH_ID,
                    &ComponentId::try_new("00000000-0000-0000-0000-0000000000e1")?,
                )
                .await?,
            codec,
            "journal",
        )
        .await?;
        builder = builder
            .declare_resource(ResourceSpecification {
                id: journal.clone(),
                purpose: ResourcePurpose::State,
                ownership: ResourceOwnership::Graph,
                binding: "journal".into(),
            })?
            .provide_resource(journal.clone(), channel.resource())?;
        Some(channel)
    } else {
        None
    };
    let mut results = Vec::new();
    let mut handled = Vec::new();
    for (name, owner) in names.iter().zip(&owners) {
        let live = EdgeDefinition::new(endpoint("source", "out"), endpoint(name, "in"));
        let provider: Arc<dyn StateStore> = Arc::new(RocksDbGraphStateStore::new(
            indexes.join(name),
            RocksIndexOptions::new(
                false,
                false,
                RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
            ),
        ));
        let query = indexed_query_factory()?.create_component_with_processing_resource(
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
            drasi_plugin_sdk::wire::Scope {
                instance_id: INSTANCE.into(),
                graph_id: ComponentBatch::GRAPH_ID.into(),
                generation: 1,
            },
            &drasi_host_sdk::plugins::PluginProcessingResource::new(provider),
            Some(owner.clone()),
        )?;
        results.push(result_reader(&query)?);
        let reaction = format!("{name}-reaction");
        let events: Events = Arc::default();
        handled.push(events.clone());
        builder = builder
            .continuous_model(
                drasi_lib::graph::ComponentName::try_new(*name).expect("fixture component name"),
                Box::new(query),
            )
            .reaction(
                drasi_lib::graph::ComponentName::try_new(reaction.as_str())
                    .expect("fixture component name"),
                Box::new(Capture {
                    descriptor: ComponentDescriptor::try_new(
                        id(&reaction),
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
            .connect(
                live.clone(),
                match &channel {
                    Some(channel) => Box::new(channel.definition().pipe(
                        journal.clone(),
                        *name,
                        SubscriptionStart::Earliest,
                    )),
                    None => Box::new(BoundedPipeConfig { capacity: 8 }),
                },
            )
            .relationship_policy(live, RelationshipPolicy::live_only())
            .connect(
                EdgeDefinition::new(endpoint(name, "out"), endpoint(&reaction, "in")),
                Box::new(BoundedPipeConfig { capacity: 8 }),
            );
    }
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_component_factories(crate::management_support::query_factories(query_factory())?)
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

async fn persistent_replay() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.db");
        rusqlite::Connection::open(&path)?
            .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);")?;
        let port = free_port();
        let url = format!("http://127.0.0.1:{port}");
        let client = drasi_http_common::client::builder()?
            .timeout(DEADLINE)
            .build()?;
        let (graph, owners) = transaction_graph(
            &plugins,
            &path,
            &directory.path().join("indexes"),
            port,
            TransactionMode::Replay,
        )
        .await?;
        let result = async {
            graph.core.start().await?;
            tokio::time::timeout(
                DEADLINE,
                graph
                    .core
                    .graph_control()?
                    .component_handle_by_name(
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
                anyhow::ensure!(progress.persistent, "replay lost persistent ownership");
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
        let cleanup = graph.core.shutdown().await.result;
        result?;
        cleanup.with_context(|| format!("SQLite replay shutdown (dynamic={dynamic})"))?;
        drop(graph);
        let (restarted, _) = transaction_graph(
            &plugins,
            &path,
            &directory.path().join("indexes"),
            port,
            TransactionMode::Replay,
        )
        .await?;
        let result = async {
            restarted.core.start().await?;
            tokio::time::timeout(
                DEADLINE,
                restarted
                    .core
                    .graph_control()?
                    .component_handle_by_name(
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
        let cleanup = restarted.core.shutdown().await.result;
        result?;
        cleanup?;
        drop(restarted);
        erase_journal_and_reuse_file(&plugins, &path).await?;
    }
    Ok(())
}

fn journal_tables(path: &Path) -> Result<usize> {
    Ok(rusqlite::Connection::open(path)?.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name LIKE '\\_\\_drasi\\_journal\\_%' ESCAPE '\\'",
        [],
        |row| row.get(0),
    )?)
}

/// Removing a journal source with erase drops exactly its journal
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
                == drasi_source_sqlite::SQLITE_REPLAY_TRANSACTIONS_KIND
        })
        .context("SQLite replay factory")?;
    let mut config = settings(path);
    config.output = SqliteOutput::Transactions;
    config.replay = Some(SqliteReplayConfig {
        max_transactions: size(8),
        max_bytes: size(8 << 20),
        stopped_history_limit_bytes: None,
    });
    let progress = || -> Result<plugins::PluginServices> {
        Ok(plugins::PluginServices {
            source_progress: Some(Arc::new(QuerySourceProgress::new(
                ComponentBatch::GRAPH_ID,
                id("first"),
            )?)),
            ..Default::default()
        })
    };
    let mut source = factory.create_component_with_services(
        id("source"),
        flat(&config, None, false),
        Some(drasi_plugin_sdk::wire::Scope {
            instance_id: INSTANCE.into(),
            graph_id: ComponentBatch::GRAPH_ID.into(),
            generation: 1,
        }),
        progress()?,
        Vec::new(),
    )?;
    source.initialize(&crate::hooks::initialize()).await?;
    tokio::time::timeout(DEADLINE, source.dispose(&crate::hooks::erase())).await??;
    anyhow::ensure!(journal_tables(path)? == 0, "erase left journal tables");
    anyhow::ensure!(
        rusqlite::Connection::open(path)?.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='items'",
            [],
            |row| row.get::<_, i64>(0)
        )? == 1,
        "erase touched a user table"
    );
    let mut retry = factory.create_component_with_services(
        id("source"),
        flat(&config, None, false),
        Some(drasi_plugin_sdk::wire::Scope {
            instance_id: INSTANCE.into(),
            graph_id: ComponentBatch::GRAPH_ID.into(),
            generation: 2,
        }),
        progress()?,
        Vec::new(),
    )?;
    retry.initialize(&crate::hooks::initialize()).await?;
    tokio::time::timeout(DEADLINE, retry.dispose(&crate::hooks::erase())).await??;
    let changes = plugins
        .source
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_source_sqlite::SQLITE_CHANGES_KIND
        })
        .context("SQLite changes factory")?;
    let mut reuse = changes.create_component(id("source"), flat(&settings(path), None, false))?;
    reuse.initialize(&crate::hooks::initialize()).await?;
    tokio::time::timeout(DEADLINE, reuse.start(&crate::hooks::start()))
        .await?
        .context("a source without a journal must start on the erased file")?;
    tokio::time::timeout(DEADLINE, reuse.stop(&crate::hooks::stop())).await??;
    Ok(())
}

/// Through the static and loaded library: in-memory
/// refusal and initSql, bearer authentication, body limits, /api/sql and
/// pause gating with Retry-After.
async fn loaded_security_pause_and_memory() -> Result<()> {
    const TOKEN: &str = "plugin-sqlite-test-token";
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let factory = plugins
            .source
            .factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref()
                    == drasi_source_sqlite::SQLITE_CHANGES_KIND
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
        let port = free_port();
        let url = format!("http://127.0.0.1:{port}");
        let client = drasi_http_common::client::builder()?
            .timeout(DEADLINE)
            .build()?;
        let mut source = factory.create_component(
            id("source"),
            json!({
                "stream":"sqlite/out",
                "initSql":"CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL)",
                "restApi":true,"restPort":port,"authToken":TOKEN,"sqlApi":true,
                "maxRequestBytes":512,
            }),
        )?;
        source.initialize(&crate::hooks::initialize()).await?;
        tokio::time::timeout(DEADLINE, source.start(&crate::hooks::start())).await??;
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
            tokio::time::timeout(DEADLINE, source.pause(&crate::hooks::pause())).await??;
            let paused = insert(2, Some(TOKEN)).await?;
            anyhow::ensure!(
                paused.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE
                    && paused.headers().contains_key("retry-after"),
                "paused write was not refused with Retry-After: {}",
                paused.status()
            );
            tokio::time::timeout(DEADLINE, source.resume(&crate::hooks::resume())).await??;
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
        let stopped = tokio::time::timeout(DEADLINE, source.stop(&crate::hooks::stop())).await;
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
    persistent_replay().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_single_multi_thread_static_and_dynamic() -> Result<()> {
    persistent_replay().await
}

async fn replay_stop_drains_accepted_sql() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.db");
        rusqlite::Connection::open(&path)?
            .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);")?;
        let port = free_port();
        let address = format!("127.0.0.1:{port}");
        let (graph, _) = transaction_graph(
            &plugins,
            &path,
            &directory.path().join("indexes"),
            port,
            TransactionMode::Replay,
        )
        .await?;
        let result = async {
            graph.core.start().await?;
            tokio::time::timeout(DEADLINE, graph.core.graph_control()?.component_handle_by_name(&drasi_core_types::ComponentName::try_new("source").expect("fixture component name"))?.wait_started()).await??;
            let mut request = tokio::net::TcpStream::connect(&address).await?;
            let body = r#"{"id":1,"value":"accepted-during-stop"}"#;
            request.write_all(format!(
                "POST /api/tables/items HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n",
                body.len(),
            ).as_bytes()).await?;
            let mut interim = [0; 25];
            tokio::time::timeout(DEADLINE, request.read_exact(&mut interim)).await??;
            anyhow::ensure!(&interim == b"HTTP/1.1 100 Continue\r\n\r\n", "request was not accepted");
            let control = graph.core.graph_control()?;
            let revision = control.desired_snapshot().revision;
            let complete_request = async {
                let mut observed = control.subscribe_observed();
                tokio::time::timeout(DEADLINE, observed.wait_for(|state| {
                    state.components.get(&id("source")).is_some_and(|source| {
                        source.lifecycle == ComponentLifecycle::Stopping
                    })
                })).await.context("source never entered stop")??;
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
            anyhow::ensure!(stop.summary == OperationSummary::Completed, "source stop failed: {stop:?}");
            let start = control.start_components(revision, GraphSelection::Exact(vec![id("source")])).await?;
            anyhow::ensure!(start.summary == OperationSummary::Completed, "source restart failed: {start:?}");
            wait_values(&graph.results, &[json!({"id":1,"value":"accepted-during-stop"})]).await?;
            Ok::<_, anyhow::Error>(())
        }.await;
        let cleanup = graph.core.shutdown().await.result;
        result?;
        cleanup?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn persistent_stop_drains_sql_current_thread() -> Result<()> {
    replay_stop_drains_accepted_sql().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_stop_drains_sql_multi_thread() -> Result<()> {
    replay_stop_drains_accepted_sql().await
}

async fn volatile_transactions() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = plugins(dynamic)?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.db");
        rusqlite::Connection::open(&path)?
            .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);")?;
        let port = free_port();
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
                    .graph_control()?
                    .component_handle_by_name(
                        &drasi_core_types::ComponentName::try_new("source")
                            .expect("fixture component name"),
                    )?
                    .wait_started(),
            )
            .await??;
            let client = drasi_http_common::client::builder()?
                .timeout(DEADLINE)
                .build()?;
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
        let cleanup = graph.core.shutdown().await.result;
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
        // A held request forces expiry regardless of the budget. Once released,
        // allow the REST listener and database worker time to join on CI.
        let stop_budget_ms = if cfg!(windows) { 1_000 } else { 80 };
        config.shutdown_timeout_ms = millis(stop_budget_ms);
        let port = free_port();
        let address = format!("127.0.0.1:{port}");
        let factory = plugins
            .source
            .factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref()
                    == drasi_source_sqlite::SQLITE_CHANGES_KIND
            })
            .context("SQLite changes factory")?;
        let mut source =
            factory.create_component(id("source"), flat(&config, Some(port), false))?;
        source.initialize(&crate::hooks::initialize()).await?;
        source.start(&crate::hooks::start()).await?;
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
                    source.stop(&crate::hooks::stop())
                )
                .await
                .is_err(),
                "in-flight stop completed without draining the request"
            );
        } else {
            let start = tokio::time::Instant::now();
            source
                .stop(&crate::hooks::stop())
                .await
                .expect_err("unfinished request must retain cleanup");
            anyhow::ensure!(
                start.elapsed() >= Duration::from_millis(stop_budget_ms),
                "cleanup returned before its deadline"
            );
        }
        anyhow::ensure!(
            source.start(&crate::hooks::start()).await.is_err(),
            "failed/cancelled cleanup permitted replacement"
        );
        request.write_all(body.as_bytes()).await?;
        let mut response = Vec::new();
        tokio::time::timeout(DEADLINE, request.read_to_end(&mut response)).await??;
        let response = String::from_utf8(response)?;
        anyhow::ensure!(
            response.starts_with("HTTP/1.1 200 OK"),
            "accepted REST request failed: {response}"
        );
        source.stop(&crate::hooks::stop()).await?;
        let released = tokio::net::TcpListener::bind(&address).await?;
        drop(released);
        source.start(&crate::hooks::start()).await?;
        let rows: Value = drasi_http_common::client::builder()?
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
        source.stop(&crate::hooks::stop()).await?;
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

async fn schema_reader_lifecycle() -> Result<()> {
    use drasi_plugin_sdk::{PluginComponent, PluginSource};
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    rusqlite::Connection::open(&path)?
        .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);")?;
    let mut source = drasi_source_sqlite::SqliteSource::new(
        id("source"),
        StreamId::try_new("sqlite/out")?,
        settings(&path),
    )?;
    let reader = source.source_schema_reader().context("schema reader")?;
    anyhow::ensure!(
        reader.describe_schema().await.is_err(),
        "schema read opened an unstarted source"
    );
    source.start(&mut crate::hooks::sdk::start()).await?;
    anyhow::ensure!(
        Arc::ptr_eq(
            &reader,
            &source.source_schema_reader().context("schema reader")?
        ),
        "getter replaced its captured reader"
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
        "schema is not actual table metadata"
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
        "plain metadata entered an active transaction"
    );
    source.stop(&crate::hooks::sdk::stop()).await?;
    anyhow::ensure!(
        transaction.await?.is_err(),
        "source stop did not abort its active SQL scope"
    );
    drop(hold);
    anyhow::ensure!(
        reader.describe_schema().await.is_err(),
        "stopped schema reader stayed active"
    );
    source.start(&mut crate::hooks::sdk::start()).await?;
    anyhow::ensure!(
        pending.await.is_err(),
        "old schema request silently moved to a replacement worker"
    );
    anyhow::ensure!(
        reader.describe_schema().await? == Some(schema),
        "fresh schema generation was not activated"
    );
    source.stop(&crate::hooks::sdk::stop()).await?;
    drop(source);
    anyhow::ensure!(
        reader.describe_schema().await.is_err(),
        "schema reader outlived source retirement"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn schema_reader_current_thread() -> Result<()> {
    schema_reader_lifecycle().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schema_reader_multi_thread() -> Result<()> {
    schema_reader_lifecycle().await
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
            if name != drasi_source_sqlite::SQLITE_CHANGES_KIND {
                config.output = SqliteOutput::Transactions;
            }
            if name == drasi_source_sqlite::SQLITE_REPLAY_TRANSACTIONS_KIND {
                config.replay = Some(SqliteReplayConfig {
                    max_transactions: size(4),
                    max_bytes: size(4 << 20),
                    stopped_history_limit_bytes: None,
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
                    json!({"stream":"sqlite/out","settings":flat(&config, None, false)}),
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
