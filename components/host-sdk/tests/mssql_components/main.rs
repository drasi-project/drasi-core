// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Real SQL Server tests never skip ARM/emulation failures. Build the three
//! matching plugin libraries, then run with Podman available.
//!
//! The stored-procedure reaction's live scenarios are not yet qualified. It is
//! an external delivery reaction with a destination cursor; its live scenarios need the
//! fixture to pre-create `<schema>.drasi_delivery_progress` (and its dead-letter table) and grant the
//! application login SELECT, INSERT, UPDATE and DELETE on it.

#[path = "../common/management.rs"]
mod management_support;

mod coverage;
mod credentials;
mod database;
#[path = "../common/hooks.rs"]
mod hooks;
#[path = "../fixtures/reaction_inputs.rs"]
mod reaction_inputs;
mod subscribers;

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use database::Database;
use drasi_core::graph::InMemoryStateStore;
use drasi_host_sdk::plugins::{self, PluginLibrary};
use drasi_lib::{graph::*, DrasiLib};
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
            drasi_bootstrap_provider_mssql::plugin()?,
            drasi_reaction_storedproc_mssql::plugin()?,
        ]
        .into_iter()
        .map(|definition| PluginLibrary::from_definition(definition).map_err(anyhow::Error::from))
        .collect();
    }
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
    [
        "source_mssql",
        "bootstrap_provider_mssql",
        "reaction_storedproc_mssql",
    ]
    .into_iter()
    .map(|name| {
        plugins::load(directory.join(format!(
            "{}drasi_{name}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        )))
        .map_err(anyhow::Error::from)
    })
    .collect()
}

/// Flat reaction settings for the fixture's application login, merged
/// with `extra` (outputs, templates, timeouts).
fn reaction_settings(db: &Database, extra: Value) -> Value {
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
    bootstrap: &plugins::PluginBootstrapFactory,
    query: ComponentId,
    configuration: Value,
    scope: drasi_plugin_sdk::wire::Scope,
    owner: Option<Arc<QuerySourceProgress>>,
) -> Result<Arc<plugins::PluginBootstrapProxy>> {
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
    let plugin = plugins::PluginLibrary::from_definition(drasi_source_mssql::plugin()?)?;
    // A coordinator reads its source's own port view; it serves the query
    // with the query's own progress.
    let view = Arc::new(QuerySourceProgress::port_view(
        scope.graph_id.as_str(),
        id("items"),
        None,
    )?);
    let coordinator = plugin.factories()[0].create_source_bootstrap(
        id("items"),
        source,
        scope.clone(),
        plugins::PluginSourceBootstrapProgress::Single(view),
        None,
    )?;
    bootstrap.create_paired_subscriber_provider(query, json!({}), scope, owner, coordinator, None)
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
    factory: &plugins::PluginComponentFactory,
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

fn subscriber_options() -> DeliveryOptions {
    DeliveryOptions {
        scope: RecoveryScope::MemoryLifetime,
        max_streams: NonZeroUsize::new(8).expect("positive stream limit"),
        receipts_per_stream: NonZeroUsize::new(8).expect("positive receipt limit"),
    }
}

/// The reaction through its actual subscriber path: the host DeliveryRunner owns
/// input progress (in the returned directory, which must outlive the proxy),
/// the reaction owns the destination cursor.
async fn create_reaction(
    factory: &plugins::PluginComponentFactory,
    id: ComponentId,
    configuration: Value,
) -> Result<(plugins::PluginDeliveryReactionProxy, tempfile::TempDir)> {
    let inputs = reaction_inputs::inputs_for(&configuration);
    let state = tempfile::Builder::new()
        .prefix("plugin-mssql-subscriber-")
        .tempdir()?;
    let provider = Arc::new(
        drasi_state_store_rocksdb::provider::RocksDbGraphStateStore::new(
            state.path(),
            drasi_state_store_rocksdb::RocksIndexOptions::new(false, false, Default::default()),
        ),
    );
    let subscriber = factory
        .create_delivery_reaction(
            id,
            configuration,
            drasi_plugin_sdk::wire::Scope {
                instance_id: "plugin-mssql".into(),
                graph_id: ComponentBatch::GRAPH_ID.into(),
                generation: 1,
            },
            provider,
            subscriber_options(),
            inputs,
        )
        .await?;
    Ok((subscriber, state))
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
/// A query's committed result set, read again in the background so that the
/// scenarios can inspect it synchronously. A failed read keeps the last
/// committed rows.
pub(crate) struct QueryRows(Arc<std::sync::Mutex<Vec<Value>>>);

impl QueryRows {
    /// The committed rows of query `name` in `core`, read again in the
    /// background while `core` exists.
    fn results(core: &Arc<DrasiLib>, name: &str) -> Self {
        let rows = Arc::new(std::sync::Mutex::new(Vec::new()));
        let current = Arc::downgrade(&rows);
        let core = Arc::downgrade(core);
        let name = drasi_core_types::ComponentName::try_new(name).expect("fixture component name");
        tokio::spawn(async move {
            while current.strong_count() > 0 {
                let Some(owner) = core.upgrade() else {
                    return;
                };
                let values = drasi_lib::test_support::results::query_rows_by_name(
                    &owner,
                    name.as_str(),
                    Duration::from_secs(1),
                )
                .await;
                drop(owner);
                match (current.upgrade(), values) {
                    (Some(rows), Ok(values)) => *rows.lock().expect("query rows") = values,
                    (None, _) => return,
                    (Some(_), Err(_)) => {}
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

/// Two subscribers with different filters on one source, both bootstrapped
/// through its paired provider, with the procedure reaction on `all`. Stopping
/// and restarting `high` never restarts the source or changes `all`.
async fn exercise(dynamic: bool) -> Result<()> {
    use subscribers::{activation, start_query, stop_query, wait_started, Subscriber};
    let mut db = Database::new().await?;
    let plugins = plugins(dynamic)?;
    let (reaction, _reaction_state) = create_reaction(
        &plugins[2].factories()[0],
        id("effect"),
        reaction_settings(&db, json!({
            "outputs":{"all":{"component":"all","port":"out"}},
            "defaultTemplate":{
                "added":{"template":db.scoped_sql("EXEC {{schema}}.ApplyEffect {{param operation}},{{param after.id}},{{param after.value}}")},
                "updated":{"template":db.scoped_sql("EXEC {{schema}}.ApplyEffect {{param operation}},{{param after.id}},{{param after.value}}")},
                "deleted":{"template":db.scoped_sql("EXEC {{schema}}.ApplyEffect {{param operation}},{{param before.id}},{{param before.value}}")}
            }
        })),
    )
    .await?;
    let graph = subscribers::graph(
        dynamic,
        "plugin-mssql",
        &db.settings(),
        Arc::new(InMemoryStateStore),
        &[
            Subscriber::new("all", "MATCH (n:Items) RETURN n.id AS id,n.value AS value"),
            Subscriber::new(
                "high",
                "MATCH (n:Items) WHERE n.value >= 20 RETURN n.id AS id,n.value AS value",
            ),
        ],
        |builder| {
            Ok(builder
                .reaction(subscribers::component_name("effect"), Box::new(reaction))
                .connect(
                    EdgeDefinition::new(endpoint("all", "out"), endpoint("effect", "in")),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                ))
        },
    )
    .await?;
    let core = graph.core.clone();
    let (all, high) = (graph.rows("all"), graph.rows("high"));
    let proof = async {
        core.start().await?;
        for name in ["all", "high"] {
            wait_started(&core, name).await?;
        }
        wait_rows(&all,json!([{"id":1,"value":10},{"id":2,"value":20}])).await?;
        wait_rows(&high,json!([{"id":2,"value":20}])).await?;
        let schema = tokio::time::timeout(Duration::from_secs(5),core.component_schema("items")).await??
            .context("Host did not retain SQL Server schema capability at factory creation")?;
        ensure!(schema.nodes.iter().any(|node| node.label == "Items" &&
            node.properties.iter().any(|property| property.name == "value")),"public inspection did not return SQL Server catalog");
        db.sql("INSERT INTO {{schema}}.Items VALUES(3,30,N'live'); UPDATE {{schema}}.Items SET value=25 WHERE id=1;")?;
        wait_rows(&all,json!([{"id":1,"value":25},{"id":2,"value":20},{"id":3,"value":30}])).await?;
        wait_rows(&high,json!([{"id":1,"value":25},{"id":2,"value":20},{"id":3,"value":30}])).await?;
        let running = activation(&core)?;
        // One subscriber stops; the source and its sibling run on.
        stop_query(&core, "high").await?;
        db.sql("BEGIN TRANSACTION; UPDATE {{schema}}.Items SET value=999 WHERE id=1; ROLLBACK; UPDATE {{schema}}.Items SET id=4 WHERE id=1; DELETE FROM {{schema}}.Items WHERE id=2;")?;
        wait_rows(&all,json!([{"id":3,"value":30},{"id":4,"value":25}])).await?;
        ensure!(activation(&core)? == running, "stopping a subscriber restarted the source");
        start_query(&core, "high").await?;
        wait_rows(&high,json!([{"id":3,"value":30},{"id":4,"value":25}])).await?;
        ensure!(activation(&core)? == running, "restarting a subscriber restarted the source");
        ensure!(json!(rows(&all)?) == json!([{"id":3,"value":30},{"id":4,"value":25}]), "the sibling changed");
        ensure!(graph.owner("all")?.snapshot().checkpoints.contains_key(&SourceProgressKey::Source(id("items"))),"actual query checkpoint missing");
        core.stop().await?;
        ensure!(!db.sql("SET NOCOUNT ON; SELECT COUNT(*) FROM {{schema}}.Effects WHERE operation=N'UPDATE' AND id=1 AND value=25")?.starts_with('0'),"procedure update was not executed");
        db.sql("UPDATE {{schema}}.Items SET value=45 WHERE id=4; UPDATE {{schema}}.Items SET value=15 WHERE id=3;")?;
        core.start().await?;
        for name in ["all", "high"] {
            wait_started(&core, name).await?;
        }
        wait_rows(&all,json!([{"id":3,"value":15},{"id":4,"value":45}])).await?;
        wait_rows(&high,json!([{"id":4,"value":45}])).await?;
        Ok::<_,anyhow::Error>(())
    }.await;
    let stopped = core.shutdown().await.result;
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
/// Settings for a server that does not resolve.
fn unreachable_settings() -> Value {
    json!({
        "host": "no-io.invalid", "database": "d", "user": "u", "password": "p",
        "tables": ["dbo.Items"], "barrierTable": "dbo.DrasiBarrier",
    })
}

/// Without a database: two subscribers on one source, each bootstrapped
/// through the source's paired provider. The graph accepts the wiring (the
/// source declares catch-up and both can use it), and the source starts at
/// once, never waiting for its subscribers: every component fails on the
/// (unresolvable) server itself, not with a topology or binding refusal.
async fn subscribed_graph(dynamic: bool) -> Result<()> {
    use subscribers::Subscriber;
    let graph = subscribers::graph(
        dynamic,
        "plugin-mssql-no-io",
        &unreachable_settings(),
        Arc::new(InMemoryStateStore),
        &[
            Subscriber::new("all", "MATCH (n:Items) RETURN n.id AS id,n.value AS value"),
            Subscriber::new(
                "high",
                "MATCH (n:Items) WHERE n.value >= 20 RETURN n.id AS id,n.value AS value",
            ),
        ],
        Ok,
    )
    .await?;
    let core = graph.core.clone();
    let proof = async {
        let started = tokio::time::timeout(Duration::from_secs(25), core.start()).await?;
        ensure!(started.is_err(), "nothing starts without a database");
        let source = subscribers::failure(&core, "items")?;
        ensure!(
            source.contains("connecting to SQL Server")
                && !source.contains("Topology")
                && !source.contains("CatchUpUnavailable"),
            "the source did not start on its own: {source}"
        );
        for name in ["all", "high"] {
            let query = subscribers::failure(&core, name)?;
            ensure!(
                !query.contains("CatchUpUnavailable") && !query.contains("Binding"),
                "subscriber {name} was refused: {query}"
            );
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = core.shutdown().await.result;
    proof?;
    stopped?;
    Ok(())
}

/// Without a database: a subscriber that commits its progress cannot catch
/// up when it returns if no paired provider feeds its source's bootstrap
/// input (here it bootstraps from a provider bound to itself). The graph
/// refuses its edge at bind, typed and alone: the source proceeds, and fails
/// only on the unresolvable server.
async fn unpaired_subscriber_is_refused_alone(dynamic: bool) -> Result<()> {
    let plugins = plugins(dynamic)?;
    let settings = unreachable_settings();
    let scope = drasi_plugin_sdk::wire::Scope {
        instance_id: "plugin-mssql-unpaired".into(),
        graph_id: ComponentBatch::GRAPH_ID.into(),
        generation: 1,
    };
    let owner = Arc::new(QuerySourceProgress::new(
        ComponentBatch::GRAPH_ID,
        id("direct"),
    )?);
    let bootstrap = bootstrap_provider(
        &plugins[1].bootstrap_factories()[0],
        id("direct"),
        provider_config(&settings, json!({"labels":["Items"]})),
        scope.clone(),
        Some(owner.clone()),
    )?;
    // A durable query: a volatile one takes a new snapshot when it returns,
    // so it is never refused.
    let state = tempfile::tempdir()?;
    let mut direct = indexed_query_factory()?.create_component_with_processing_resource(
        id("direct"),
        json!({
            "query": "MATCH (n:Items) RETURN n.id AS id,n.value AS value",
            "stream": stream("direct"), "outboxCapacity": 32, "bootstrap": true,
        }),
        scope,
        &drasi_host_sdk::plugins::PluginProcessingResource::new(Arc::new(
            drasi_state_store_rocksdb::provider::RocksDbGraphStateStore::new(
                state.path(),
                drasi_state_store_rocksdb::RocksIndexOptions::new(false, false, Default::default()),
            ),
        )),
        Some(owner),
    )?;
    direct.bind_bootstrap_provider(Arc::new(plugins::PluginBootstrapResource(bootstrap)))?;
    let source_factory = plugins[0].factories()[0].clone();
    let (source, secrets) = source_specification(&source_factory, &settings)?;
    let builder = ComponentBatch::builder()
        .declare_resource(ResourceSpecification {
            id: resource("settings"),
            purpose: ResourcePurpose::SecretStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "settings".into(),
        })?
        .provide_resource(
            resource("settings"),
            ResourceHandle::new(
                ResourcePurpose::SecretStore,
                Arc::new(ConfigurationResolverResource(Arc::new(Settings(secrets)))),
            ),
        )?
        .component(subscribers::component_name("items"), source, source_factory)
        .bind_stream(endpoint("items", "out"), stream("items"))
        .continuous_model(subscribers::component_name("direct"), Box::new(direct))
        .bind_stream(endpoint("direct", "out"), stream("direct"))
        .connect(
            EdgeDefinition::new(endpoint("items", "out"), endpoint("direct", "in")),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        );
    let core = DrasiLib::builder()
        .with_component_factories(crate::management_support::query_factories(query_factory())?)
        .with_id("plugin-mssql-unpaired")
        .with_allow_external_component_ids(true)
        .with_components(builder.build()?)
        .build()
        .await?;
    let proof = async {
        let started = tokio::time::timeout(Duration::from_secs(25), core.start()).await?;
        ensure!(started.is_err(), "nothing starts without a database");
        let refused = subscribers::failure(&core, "direct")?;
        ensure!(
            refused.contains("CatchUpUnavailable") && refused.contains("Binding"),
            "the unpaired subscriber was not refused at bind: {refused}"
        );
        let observed = core
            .graph_control()?
            .component_handle_by_name(&drasi_core_types::ComponentName::try_new("items")?)?
            .observed()?;
        ensure!(
            observed.failure.as_ref().is_none_or(|failure| {
                let failure = format!("{failure:?}");
                failure.contains("connecting to SQL Server") && !failure.contains("Binding")
            }),
            "the source was refused with its subscriber: {:?}",
            observed.failure
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = core.shutdown().await.result;
    proof?;
    stopped?;
    Ok(())
}
#[tokio::test]
async fn static_subscribed_source_starts_at_once_without_a_database() -> Result<()> {
    subscribed_graph(false).await
}
#[tokio::test]
async fn dynamic_subscribed_source_starts_at_once_without_a_database() -> Result<()> {
    subscribed_graph(true).await
}
#[tokio::test]
async fn static_unpaired_subscriber_is_refused_alone_without_a_database() -> Result<()> {
    unpaired_subscriber_is_refused_alone(false).await
}
#[tokio::test]
async fn dynamic_unpaired_subscriber_is_refused_alone_without_a_database() -> Result<()> {
    unpaired_subscriber_is_refused_alone(true).await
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
