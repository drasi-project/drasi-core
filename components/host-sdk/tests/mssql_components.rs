// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Real SQL Server tests never skip ARM/emulation failures. Build the three
//! matching plugin libraries, then run with Podman available.
//!
//! Live qualification is deferred (CW-78). The stored-procedure sink is an
//! external consumer with a destination cursor; its live scenarios need the
//! fixture to pre-create `<schema>.drasi_delivery_progress` (and its dead-letter table) and grant the
//! application login SELECT, INSERT, UPDATE and DELETE on it.

#[path = "fixtures/mssql/coverage.rs"]
mod coverage;
#[path = "fixtures/mssql/credentials.rs"]
mod credentials;
#[path = "fixtures/mssql/database.rs"]
mod database;
#[path = "common/hooks.rs"]
mod hooks;
#[path = "fixtures/sink_inputs.rs"]
mod sink_inputs;

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use database::Database;
use drasi_core::computation::InMemoryComputationProvider;
use drasi_host_sdk::computation::{self, PluginLibrary};
use drasi_lib::{computation::v1::*, DrasiLib};
use serde_json::{json, Value};
use std::{collections::BTreeMap, num::NonZeroUsize, path::PathBuf, sync::Arc, time::Duration};

/// Component IDs are UUIDs. Fixture names map to a stable UUID derived from
/// the name (SipHash with fixed keys), so every reference to a name agrees.
fn id(value: &str) -> ComponentId {
    use std::hash::{Hash, Hasher};
    ComponentId::try_new(value).unwrap_or_else(|_| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut hasher);
        let bits = hasher.finish() & 0xffff_ffff_ffff;
        ComponentId::try_new(format!("00000000-0000-4000-8000-{bits:012x}")).expect("fixture id")
    })
}
fn resource(value: &str) -> ResourceId {
    ResourceId::try_new(value).expect("resource")
}
fn stream(value: &str) -> StreamId {
    StreamId::try_new(format!("{value}/out")).expect("stream")
}
fn endpoint(value: &str, port: &str) -> Endpoint {
    Endpoint::new(id(value), PortId::try_new(port).expect("port"))
}

fn plugins(dynamic: bool) -> Result<Vec<Arc<PluginLibrary>>> {
    if !dynamic {
        return [
            drasi_source_mssql::plugin()?,
            drasi_bootstrap_mssql::plugin()?,
            drasi_reaction_storedproc_mssql::plugin()?,
        ]
        .into_iter()
        .map(PluginLibrary::from_definition)
        .collect();
    }
    let directory = match std::env::var_os("DRASI_PLUGIN_DIR") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()?
            .parent()
            .context("test executable directory")?
            .parent()
            .context("library directory")?
            .join("plugins"),
    };
    [
        "source_mssql",
        "bootstrap_mssql",
        "reaction_storedproc_mssql",
    ]
    .into_iter()
    .map(|name| {
        computation::load(directory.join(format!(
            "{}drasi_{name}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        )))
    })
    .collect()
}

/// Flat sink settings for the fixture's application login, merged
/// with `extra` (outputs, templates, timeouts).
fn sink_settings(db: &Database, extra: Value) -> Value {
    let connection = db.settings();
    let mut settings = json!({
        "host": connection["host"], "port": connection["port"],
        "database": connection["database"], "user": connection["user"],
        "password": connection["password"], "encryption": "required",
        "trustServerCertificate": connection["trustServerCertificate"],
        "progressTable": format!("{}.drasi_delivery_progress", db.schema.to_lowercase()),
        "commandTimeoutMs": 15000, "connectTimeoutMs": 15000, "shutdownTimeoutMs": 10000,
    });
    if let (Some(settings), Some(extra)) = (settings.as_object_mut(), extra.as_object()) {
        settings.extend(extra.clone());
    }
    settings
}

/// A bootstrap provider's flat configuration: the shared source settings
/// beside the provider's own `source`, `stream` and `labels`.
/// A provider as the graph creates it. A paired factory's provider is opened
/// by the in-process SQL Server source factory's coordinator for `items`
/// (stream `items/out`) from the source fields of `configuration`, bound to
/// `owner`. The read-only snapshot serves `items` from the session.
fn bootstrap_provider(
    bootstrap: &computation::PluginBootstrapFactory,
    query: ComponentId,
    configuration: Value,
    scope: drasi_plugin_sdk::Scope,
    owner: Option<Arc<QuerySourceProgress>>,
) -> Result<Arc<computation::PluginBootstrapProxy>> {
    if !bootstrap.requires_source_bootstrap() {
        return bootstrap.create_provider(
            query,
            configuration,
            Some(scope),
            owner,
            drasi_plugin_sdk::BootstrapSession::new(
                Some(drasi_plugin_sdk::ServedSource {
                    source: id("items"),
                    stream: stream("items"),
                }),
                None,
            ),
        );
    }
    let owner = owner.context("a paired SQL Server provider requires its query's owner")?;
    let mut source = configuration;
    if let Some(object) = source.as_object_mut() {
        object.remove("stopTimeoutMs");
        object.remove("labels");
        object.insert("stream".into(), json!(stream("items")));
    }
    let plugin = computation::PluginLibrary::from_definition(drasi_source_mssql::plugin()?)?;
    let coordinator = plugin.factories()[0].create_source_bootstrap(
        id("items"),
        source,
        scope.clone(),
        computation::PluginSourceBootstrapProgress::Single(owner.clone()),
    )?;
    bootstrap.create_paired_query_provider(query, json!({}), scope, owner, coordinator, None)
}

fn provider_config(settings: &Value, own: Value) -> Value {
    let mut config = settings.clone();
    if let (Some(config), Some(own)) = (config.as_object_mut(), own.as_object()) {
        config.extend(own.clone());
    }
    config
}

/// The source's specification: the flat settings with `password` as a
/// secret reference resolved by the fixture's secret store (key
/// `password`), which `secrets` returns.
fn source_specification(
    factory: &computation::PluginComponentFactory,
    settings: &Value,
) -> Result<(ComponentSpecification, BTreeMap<String, Value>)> {
    let mut literal = settings.clone();
    let password = literal
        .as_object_mut()
        .context("settings object")?
        .remove("password")
        .unwrap_or(Value::Null);
    literal["stream"] = json!(stream("items"));
    let mut specification = factory.specification(id("items"), literal)?;
    specification.configuration.insert(
        "password".into(),
        ConfigurationValue::Reference {
            resource: resource("settings"),
            key: "password".into(),
            secret: true,
        },
    );
    Ok((
        specification,
        BTreeMap::from([("password".into(), password)]),
    ))
}

fn consumer_options() -> DeliveryOptions {
    DeliveryOptions {
        scope: RecoveryScope::MemoryLifetime,
        max_streams: NonZeroUsize::new(8).expect("positive stream limit"),
        receipts_per_stream: NonZeroUsize::new(8).expect("positive receipt limit"),
    }
}

/// The sink through its actual consumer path: the host DeliveryRunner owns
/// input progress (in the returned directory, which must outlive the proxy),
/// the sink owns the destination cursor.
async fn create_sink(
    factory: &computation::PluginComponentFactory,
    id: ComponentId,
    configuration: Value,
) -> Result<(computation::PluginConsumerProxy, tempfile::TempDir)> {
    let inputs = sink_inputs::inputs_for(&configuration);
    let state = tempfile::Builder::new()
        .prefix("plugin-mssql-consumer-")
        .tempdir()?;
    let provider = Arc::new(
        drasi_index_rocksdb::computation::RocksDbComputationProvider::new(
            state.path(),
            drasi_index_rocksdb::RocksIndexOptions::new(false, false, Default::default()),
        ),
    );
    let consumer = factory
        .create_consumer_with_inputs(
            id,
            configuration,
            drasi_plugin_sdk::Scope {
                instance_id: "plugin-mssql".into(),
                graph_id: ComponentBatch::GRAPH_ID.into(),
                generation: 1,
            },
            provider,
            consumer_options(),
            inputs,
        )
        .await?;
    Ok((consumer, state))
}

struct Settings(BTreeMap<String, Value>);
#[async_trait]
impl ConfigurationResolver for Settings {
    fn validate_reference(&self, key: &str) -> Result<()> {
        ensure!(self.0.contains_key(key), "unknown SQL Server test setting");
        Ok(())
    }
    async fn resolve(&self, key: &str) -> Result<Value> {
        self.validate_reference(key)?;
        Ok(self.0[key].clone())
    }
}
/// A plugin query's committed result set, read again in the background so
/// that the scenarios can inspect it synchronously. A failed read keeps the
/// last committed rows.
pub(crate) struct QueryRows(Arc<std::sync::Mutex<Vec<Value>>>);

impl QueryRows {
    fn new(reader: Arc<dyn SnapshotProvider>) -> Self {
        let rows = Arc::new(std::sync::Mutex::new(Vec::new()));
        let current = Arc::downgrade(&rows);
        tokio::spawn(async move {
            while current.strong_count() > 0 {
                if let Ok(snapshot) = reader.snapshot().await {
                    let values = snapshot
                        .records()
                        .values()
                        .map(|record| {
                            Ok(QueryChangeCodec::row_values_to_json(
                                &QueryChangeCodec::decode_row(record)?.values,
                            ))
                        })
                        .collect::<Result<Vec<_>>>();
                    match (current.upgrade(), values) {
                        (Some(rows), Ok(values)) => {
                            *rows.lock().expect("query rows") = values;
                        }
                        (None, _) => return,
                        (Some(_), Err(_)) => {}
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        });
        Self(rows)
    }
}

/// The statically linked continuous query plugin, defined once so that every
/// declaration of a test uses the same actual factories.
fn query_plugin() -> Result<Arc<PluginLibrary>> {
    static PLUGIN: std::sync::OnceLock<Arc<PluginLibrary>> = std::sync::OnceLock::new();
    if let Some(plugin) = PLUGIN.get() {
        return Ok(plugin.clone());
    }
    let plugin = PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?;
    Ok(PLUGIN.get_or_init(|| plugin).clone())
}

/// The query plugin's `QueryConfig` authoring factory.
fn query_factory() -> Arc<dyn ComponentFactory> {
    query_plugin()
        .and_then(|plugin| plugin.query_factory())
        .expect("query authoring factory")
}

/// The query plugin's indexed query factory.
fn indexed_query_factory() -> Result<Arc<computation::PluginComponentFactory>> {
    query_plugin()?
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == "drasi.query/indexed")
        .cloned()
        .context("indexed query factory")
}

fn result_reader(query: &computation::PluginComponentProxy) -> Result<QueryRows> {
    Ok(QueryRows::new(
        query
            .output_readers()
            .ports()
            .get(&PortId::try_new("out")?)
            .and_then(|readers| readers.snapshot())
            .cloned()
            .context("query result snapshot reader")?,
    ))
}

fn rows(result: &QueryRows) -> Result<Vec<Value>> {
    let mut rows = result
        .0
        .lock()
        .map_err(|_| anyhow::anyhow!("query rows poisoned"))?
        .clone();
    rows.sort_by_key(|row| row["id"].as_i64());
    Ok(rows)
}
async fn wait_rows(result: &QueryRows, expected: Value) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            if json!(rows(result)?) == expected {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .with_context(|| format!("SQL Server rows deadline: actual {:?}", rows(result)))?
}

async fn exercise(dynamic: bool) -> Result<()> {
    let mut db = Database::new().await?;
    let plugins = plugins(dynamic)?;
    // The source's single progress owner is its only query.
    let owner = Arc::new(QuerySourceProgress::new(
        ComponentBatch::GRAPH_ID,
        id("all"),
    )?);
    let bootstrap_factory = &plugins[1].bootstrap_factories()[0];
    let bootstrap = crate::bootstrap_provider(
        bootstrap_factory,
        id("all"),
        provider_config(&db.settings(), json!({"labels":["Items"]})),
        drasi_plugin_sdk::Scope {
            instance_id: "plugin-mssql".into(),
            graph_id: ComponentBatch::GRAPH_ID.into(),
            generation: 1,
        },
        Some(owner.clone()),
    )?;
    let mut query = indexed_query_factory()?.create_component_with_processing_owner(
        id("all"),
        json!({
            "query": "MATCH (n:Items) RETURN n.id AS id,n.value AS value",
            "stream": stream("all"), "outboxCapacity": 32,
            "volatile": true, "bootstrap": true,
        }),
        drasi_plugin_sdk::Scope {
            instance_id: "plugin-mssql".into(),
            graph_id: ComponentBatch::GRAPH_ID.into(),
            generation: 1,
        },
        Arc::new(InMemoryComputationProvider),
        Some(owner.clone()),
    )?;
    query.bind_bootstrap_provider(Arc::new(computation::PluginBootstrapResource(bootstrap)))?;
    let results = [result_reader(&query)?];
    let source_factory = plugins[0].factories()[0].clone();
    let (mut source, secrets) = source_specification(&source_factory, &db.settings())?;
    source
        .dependencies
        .insert("source_progress".into(), vec![resource("progress")]);
    let (sink, _sink_state) = create_sink(
        &plugins[2].factories()[0],
        id("effect"),
        sink_settings(&db, json!({
            "outputs":{"all":{"component":"all","port":"out"}},
            "defaultTemplate":{
                "added":{"template":db.scoped_sql("EXEC {{schema}}.ApplyEffect {{param operation}},{{param after.id}},{{param after.value}}")},
                "updated":{"template":db.scoped_sql("EXEC {{schema}}.ApplyEffect {{param operation}},{{param after.id}},{{param after.value}}")},
                "deleted":{"template":db.scoped_sql("EXEC {{schema}}.ApplyEffect {{param operation}},{{param before.id}},{{param before.value}}")}
            }
        })),
    )
    .await?;
    let mut builder = ComponentBatch::builder();
    for (name, role, handle) in [
        (
            "settings",
            ResourceRole::SecretStore,
            ResourceHandle::new(
                ResourceRole::SecretStore,
                Arc::new(ConfigurationResolverResource(Arc::new(Settings(
                    secrets.clone(),
                )))),
            ),
        ),
        (
            "progress",
            ResourceRole::Checkpoint,
            ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(QuerySourceProgressResource(owner.clone())),
            )
            .with_capabilities(ResourceCapabilities::VOLATILE),
        ),
    ] {
        builder = builder
            .declare_resource(ResourceSpecification {
                id: resource(name),
                role,
                ownership: ResourceOwnership::Borrowed,
                binding: name.into(),
            })?
            .provide_resource(resource(name), handle)?;
    }
    builder = builder
        .component(
            drasi_lib::computation::v1::ComponentName::try_new("items")
                .expect("fixture component name"),
            source,
            source_factory,
        )
        .sink(
            drasi_lib::computation::v1::ComponentName::try_new("effect")
                .expect("fixture component name"),
            Box::new(sink),
        )
        .bind_stream(endpoint("items", "out"), stream("items"))
        .transformer(
            drasi_lib::computation::v1::ComponentName::try_new("all")
                .expect("fixture component name"),
            Box::new(query),
        )
        .bind_stream(endpoint("all", "out"), stream("all"))
        .connect(
            EdgeDefinition::new(endpoint("items", "out"), endpoint("all", "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        );
    builder = builder.connect(
        EdgeDefinition::new(endpoint("all", "out"), endpoint("effect", "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let core = DrasiLib::builder()
        .with_query_factory(query_factory())
        .with_id("plugin-mssql")
        .with_allow_external_component_ids(true)
        .with_components(builder.build()?)
        .build()
        .await?;
    let proof = async {
        core.start().await?;
        tokio::time::timeout(
            Duration::from_secs(25),
            core.component_by_name(&drasi_core_types::ComponentName::try_new("all")?)?.wait_started(),
        )
        .await??;
        wait_rows(&results[0],json!([{"id":1,"value":10},{"id":2,"value":20}])).await?;
        let schema = tokio::time::timeout(Duration::from_secs(5),core.get_source_schema_by_name(&drasi_core_types::ComponentName::try_new("items").expect("fixture component name"))).await??
            .context("Host did not retain SQL Server schema capability at factory creation")?;
        ensure!(schema.nodes.iter().any(|node| node.label == "Items" &&
            node.properties.iter().any(|property| property.name == "value")),"public inspection did not return SQL Server catalog");
        db.sql("INSERT INTO {{schema}}.Items VALUES(3,30,N'live'); UPDATE {{schema}}.Items SET value=25 WHERE id=1;")?;
        wait_rows(&results[0],json!([{"id":1,"value":25},{"id":2,"value":20},{"id":3,"value":30}])).await?;
        db.sql("BEGIN TRANSACTION; UPDATE {{schema}}.Items SET value=999 WHERE id=1; ROLLBACK; UPDATE {{schema}}.Items SET id=4 WHERE id=1; DELETE FROM {{schema}}.Items WHERE id=2;")?;
        wait_rows(&results[0],json!([{"id":3,"value":30},{"id":4,"value":25}])).await?;
        ensure!(owner.snapshot().checkpoints.contains_key(&SourceProgressKey::Source(id("items"))),"actual query checkpoint missing");
        core.stop().await?;
        ensure!(!db.sql("SET NOCOUNT ON; SELECT COUNT(*) FROM {{schema}}.Effects WHERE operation=N'UPDATE' AND id=1 AND value=25")?.starts_with('0'),"procedure update was not executed");
        db.sql("UPDATE {{schema}}.Items SET value=45 WHERE id=4;")?;
        core.start().await?;
        core.component_by_name(&drasi_core_types::ComponentName::try_new("all")?)?.wait_started().await?;
        wait_rows(&results[0],json!([{"id":3,"value":30},{"id":4,"value":45}])).await?;
        Ok::<_,anyhow::Error>(())
    }.await;
    let stopped = core.shutdown().await;
    let removed = db.remove();
    proof?;
    stopped?;
    removed?;
    Ok(())
}

#[test]
fn static_metadata_has_all_three_real_roles() -> Result<()> {
    let plugins = plugins(false)?;
    assert_eq!(plugins[0].factories().len(), 1);
    assert_eq!(plugins[1].bootstrap_factories().len(), 2);
    assert_eq!(plugins[2].factories().len(), 1);
    Ok(())
}
#[test]
fn dynamic_metadata_has_all_three_real_roles() -> Result<()> {
    let plugins = plugins(true)?;
    assert_eq!(plugins[0].factories().len(), 1);
    assert_eq!(plugins[1].bootstrap_factories().len(), 2);
    assert_eq!(plugins[2].factories().len(), 1);
    Ok(())
}
/// Database-free: the source and both bootstrap providers take the flat
/// settings with `password` as their only secret, and reject the previous
/// nested format, through the static definitions and the built libraries.
fn flat_configuration(dynamic: bool) -> Result<()> {
    let plugins = plugins(dynamic)?;
    let source = &plugins[0].factories()[0];
    let fields = &source.metadata().configuration.fields;
    let secrets: Vec<_> = fields
        .iter()
        .filter(|(_, field)| field.secret)
        .map(|(name, _)| name.as_str())
        .collect();
    ensure!(secrets == ["password"], "source secrets: {secrets:?}");
    let flat =
        json!({"stream": stream("items"), "host": "no-io.invalid", "database": "d", "user": "u"});
    let (specification, secrets) = source_specification(source, &flat)?;
    ensure!(
        specification.configuration.contains_key("password") && secrets.contains_key("password")
    );
    ensure!(
        source
            .specification(
                id("00000000-0000-0000-0000-0000000001b3"),
                json!({"stream": stream("items"), "settings": {}})
            )
            .is_err(),
        "the nested settings object is rejected"
    );
    for bootstrap in plugins[1].bootstrap_factories() {
        let fields = &bootstrap.metadata().configuration.fields;
        if bootstrap.requires_source_bootstrap() {
            // The paired provider takes no configuration: the source owns
            // its settings and barrier table.
            ensure!(fields.is_empty(), "the paired provider takes no settings");
            continue;
        }
        ensure!(
            fields.iter().filter(|(_, field)| field.secret).count() == 1
                && fields["password"].secret
                && !fields.contains_key("source")
                && !fields.contains_key("stream"),
            "bootstrap settings are flat"
        );
    }
    Ok(())
}
#[test]
fn static_flat_configuration_with_one_secret() -> Result<()> {
    flat_configuration(false)
}
#[test]
fn dynamic_flat_configuration_with_one_secret() -> Result<()> {
    flat_configuration(true)
}
/// Without a database: the source binds its single subscriber's progress as
/// `source_progress`, paired with that subscriber's coordinated bootstrap.
/// The graph accepts the wiring, and the source follows its owner: when the
/// subscriber's bootstrap cannot reach the (unresolvable) server, the source
/// fails with the owner's failure, not a topology refusal.
async fn single_owner_graph(dynamic: bool) -> Result<()> {
    let plugins = plugins(dynamic)?;
    let settings = json!({
        "host": "no-io.invalid", "database": "d", "user": "u", "password": "p",
        "tables": ["dbo.Items"], "barrierTable": "dbo.DrasiBarrier",
    });
    let scope = drasi_plugin_sdk::Scope {
        instance_id: "plugin-mssql-no-io".into(),
        graph_id: ComponentBatch::GRAPH_ID.into(),
        generation: 1,
    };
    let owner = Arc::new(QuerySourceProgress::new(
        ComponentBatch::GRAPH_ID,
        id("all"),
    )?);
    let bootstrap = bootstrap_provider(
        &plugins[1].bootstrap_factories()[0],
        id("all"),
        provider_config(&settings, json!({"labels":["Items"]})),
        scope.clone(),
        Some(owner.clone()),
    )?;
    let mut query = indexed_query_factory()?.create_component_with_processing_owner(
        id("all"),
        json!({
            "query": "MATCH (n:Items) RETURN n.id AS id,n.value AS value",
            "stream": stream("all"), "outboxCapacity": 32,
            "volatile": true, "bootstrap": true,
        }),
        scope,
        Arc::new(InMemoryComputationProvider),
        Some(owner.clone()),
    )?;
    query.bind_bootstrap_provider(Arc::new(computation::PluginBootstrapResource(bootstrap)))?;
    let source_factory = plugins[0].factories()[0].clone();
    let (mut source, secrets) = source_specification(&source_factory, &settings)?;
    source
        .dependencies
        .insert("source_progress".into(), vec![resource("progress")]);
    let mut builder = ComponentBatch::builder();
    for (name, role, handle) in [
        (
            "settings",
            ResourceRole::SecretStore,
            ResourceHandle::new(
                ResourceRole::SecretStore,
                Arc::new(ConfigurationResolverResource(Arc::new(Settings(secrets)))),
            ),
        ),
        (
            "progress",
            ResourceRole::Checkpoint,
            ResourceHandle::new(
                ResourceRole::Checkpoint,
                Arc::new(QuerySourceProgressResource(owner)),
            )
            .with_capabilities(ResourceCapabilities::VOLATILE),
        ),
    ] {
        builder = builder
            .declare_resource(ResourceSpecification {
                id: resource(name),
                role,
                ownership: ResourceOwnership::Borrowed,
                binding: name.into(),
            })?
            .provide_resource(resource(name), handle)?;
    }
    let builder = builder
        .component(
            drasi_lib::computation::v1::ComponentName::try_new("items")
                .expect("fixture component name"),
            source,
            source_factory,
        )
        .bind_stream(endpoint("items", "out"), stream("items"))
        .transformer(
            drasi_lib::computation::v1::ComponentName::try_new("all")
                .expect("fixture component name"),
            Box::new(query),
        )
        .bind_stream(endpoint("all", "out"), stream("all"))
        .connect(
            EdgeDefinition::new(endpoint("items", "out"), endpoint("all", "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        );
    let core = DrasiLib::builder()
        .with_query_factory(query_factory())
        .with_id("plugin-mssql-no-io")
        .with_allow_external_component_ids(true)
        .with_components(builder.build()?)
        .build()
        .await?;
    let proof = async {
        let started = tokio::time::timeout(Duration::from_secs(25), core.start()).await?;
        ensure!(started.is_err(), "nothing starts without a database");
        let failure = |name: &str| -> Result<String> {
            let name = drasi_core_types::ComponentName::try_new(name)?;
            Ok(format!(
                "{:?}",
                core.component_by_name(&name)?.observed()?.failure
            ))
        };
        let query = failure("all")?;
        ensure!(query.contains("connecting to SQL Server"), "{query}");
        let source = failure("items")?;
        ensure!(
            source.contains("progress is fenced") && !source.contains("Topology"),
            "the source did not follow its owner's progress: {source}"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = core.shutdown().await;
    proof?;
    stopped?;
    Ok(())
}
#[tokio::test]
async fn static_single_owner_source_follows_its_subscriber_without_a_database() -> Result<()> {
    single_owner_graph(false).await
}
#[tokio::test]
async fn dynamic_single_owner_source_follows_its_subscriber_without_a_database() -> Result<()> {
    single_owner_graph(true).await
}
#[tokio::test]
#[ignore = "requires an explicitly configured isolated SQL Server fixture"]
async fn static_current_thread_real_sql_server() -> Result<()> {
    exercise(false).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an explicitly configured isolated SQL Server fixture"]
async fn static_multi_thread_real_sql_server() -> Result<()> {
    exercise(false).await
}
#[tokio::test]
#[ignore = "requires an explicitly configured isolated SQL Server fixture"]
async fn dynamic_current_thread_real_sql_server() -> Result<()> {
    exercise(true).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an explicitly configured isolated SQL Server fixture"]
async fn dynamic_multi_thread_real_sql_server() -> Result<()> {
    exercise(true).await
}
