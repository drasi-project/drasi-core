// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Requires Podman and the three separately rebuilt native MySQL libraries.

#[path = "../common/management.rs"]
mod management_support;

#[path = "../common/hooks.rs"]
mod hooks;
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::graph::{InMemoryStateStore, StateStore};
use drasi_host_sdk::plugins::{self, PluginLibrary};
use drasi_lib::{graph::*, DrasiLib};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;

const INSTANCE: &str = "plugin-mysql-family";
#[path = "../fixtures/mysql/database.rs"]
mod database;
mod definition;
mod identity;
mod parity;
#[path = "../fixtures/reaction_inputs.rs"]
mod reaction_inputs;
mod storedproc;
mod subscribers;
mod teardown;
use database::Database;
fn id(value: &str) -> ComponentId {
    ComponentId::try_new(database::fixture_id(value)).expect("id")
}
fn resource(value: &str) -> ResourceId {
    ResourceId::try_new(value).expect("resource")
}
fn endpoint(value: &str, port: &str) -> Endpoint {
    Endpoint::new(id(value), PortId::try_new(port).expect("port"))
}
fn stream(value: &str) -> StreamId {
    StreamId::try_new(value).expect("stream")
}
fn scope() -> drasi_plugin_sdk::wire::Scope {
    drasi_plugin_sdk::wire::Scope {
        instance_id: INSTANCE.into(),
        graph_id: ComponentBatch::GRAPH_ID.into(),
        generation: 1,
    }
}

struct Capture {
    descriptor: ComponentDescriptor,
    sender: mpsc::Sender<ChangeEnvelope>,
}
#[async_trait]
impl Component for Capture {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Reaction for Capture {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.sender.send(input.envelope).await?;
        Ok(())
    }
}

async fn next(receiver: &mut mpsc::Receiver<ChangeEnvelope>) -> Result<ChangeEnvelope> {
    tokio::time::timeout(Duration::from_secs(10), receiver.recv())
        .await?
        .context("real query output")
}

/// Secret store for the managed definitions: only the top-level `password`
/// fields are secret references; everything else is literal.
struct Settings {
    source: Value,
    reaction: Value,
}
#[async_trait]
impl ConfigurationResolver for Settings {
    fn validate_reference(&self, key: &str) -> Result<()> {
        anyhow::ensure!(
            matches!(key, "source-password" | "reaction-password"),
            "unknown MySQL settings"
        );
        Ok(())
    }
    async fn resolve(&self, key: &str) -> Result<Value> {
        self.validate_reference(key)?;
        Ok(match key {
            "source-password" => self.source["password"].clone(),
            _ => self.reaction["password"].clone(),
        })
    }
}

/// The flat source configuration: the shared settings plus the factory's
/// mode fields (`stream`).
fn source_configuration(settings: &Value, mode: Value) -> Value {
    let mut configuration = settings.clone();
    let object = configuration
        .as_object_mut()
        .expect("source settings object");
    for (name, value) in mode.as_object().expect("source mode object") {
        object.insert(name.clone(), value.clone());
    }
    configuration
}

/// The managed source definition: literal fields, the password as a secret
/// reference to `source-password`.
fn source_specification(
    factory: &plugins::PluginComponentFactory,
    settings: &Value,
    mode: Value,
) -> Result<ComponentSpecification> {
    let mut literal = source_configuration(settings, mode);
    literal
        .as_object_mut()
        .context("source settings object")?
        .remove("password");
    let mut source = factory.specification(id("source"), literal)?;
    source.configuration.insert(
        "password".into(),
        ConfigurationValue::Reference {
            resource: resource("settings"),
            key: "source-password".into(),
            secret: true,
        },
    );
    Ok(source)
}

/// The standalone snapshot's configuration: the shared settings alone. The
/// served source and stream come from the graph relation (see
/// [`bootstrap_provider`]); paired providers take no configuration.
fn bootstrap_configuration(settings: &Value) -> Value {
    // The snapshot takes only the keys it publishes, and refuses the source's own.
    let published = drasi_bootstrap_provider_mysql::definition().published();
    let mut configuration = settings.clone();
    if let Some(object) = configuration.as_object_mut() {
        object.retain(|key, _| published.fields.contains_key(key));
    }
    configuration
}

/// A standalone provider as the graph creates it: it serves `source` and its
/// stream from the session. Paired providers are opened by the source's
/// coordinator through the graph's bootstrap lane (see [`tracked_graph`]).
fn bootstrap_provider(
    bootstrap: &plugins::PluginBootstrapFactory,
    query: ComponentId,
    configuration: Value,
    owner: Option<Arc<QuerySourceProgress>>,
) -> Result<Arc<plugins::PluginBootstrapProxy>> {
    anyhow::ensure!(
        !bootstrap.requires_source_bootstrap(),
        "a paired MySQL provider serves its source's subscribers through the graph"
    );
    bootstrap.create_provider(
        query,
        configuration,
        Some(scope()),
        owner,
        drasi_plugin_sdk::BootstrapSession::new(
            Some(drasi_plugin_sdk::ServedSource {
                source: id("source"),
                stream: stream("changes"),
            }),
            None,
        ),
    )
}

fn source_limits(settings: &Value) -> Result<SourceTransactionLimits> {
    Ok(serde_json::from_value(json!({
        "max_changes": settings["maxTransactionChanges"],
        "max_bytes": settings["maxTransactionBytes"],
        "max_duration_ms": settings["maxTransactionDurationMs"],
    }))?)
}

fn name(value: &str) -> drasi_lib::graph::ComponentName {
    drasi_lib::graph::ComponentName::try_new(value).expect("fixture component name")
}

fn libraries(dynamic: bool) -> Result<Vec<Arc<PluginLibrary>>> {
    if !dynamic {
        return [
            drasi_source_mysql::plugin()?,
            drasi_bootstrap_provider_mysql::plugin()?,
            drasi_reaction_storedproc_mysql::plugin()?,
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
        "source_mysql",
        "bootstrap_provider_mysql",
        "reaction_storedproc_mysql",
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

/// The committed result set of a plugin query and its output sequence.
pub(crate) struct QueryRowsSnapshot {
    pub(crate) as_of_sequence: u64,
    pub(crate) rows: Vec<Value>,
}

/// A plugin query's committed result set, read from its snapshot reader when
/// a scenario inspects it. A failed read (the query is stopped) returns the
/// last committed rows read.
pub(crate) struct QueryRows {
    reader: Arc<dyn SnapshotProvider>,
    last: std::sync::Mutex<(u64, Vec<Value>)>,
}

impl QueryRows {
    fn new(reader: Arc<dyn SnapshotProvider>) -> Self {
        Self {
            reader,
            last: std::sync::Mutex::new((0, Vec::new())),
        }
    }

    pub(crate) async fn snapshot(&self) -> Result<QueryRowsSnapshot> {
        if let Ok(snapshot) = self.reader.snapshot().await {
            let rows = snapshot
                .records()
                .values()
                .map(|record| {
                    Ok(QueryChangeCodec::row_values_to_json(
                        &QueryChangeCodec::decode_row(record)?.values,
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            *self
                .last
                .lock()
                .map_err(|_| anyhow::anyhow!("query rows poisoned"))? =
                (snapshot.cursor().sequence(), rows);
        }
        let last = self
            .last
            .lock()
            .map_err(|_| anyhow::anyhow!("query rows poisoned"))?;
        Ok(QueryRowsSnapshot {
            as_of_sequence: last.0,
            rows: last.1.clone(),
        })
    }
}

async fn rows(results: &QueryRows) -> Result<Vec<Value>> {
    Ok(results.snapshot().await?.rows)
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

/// A plugin query evaluating `definition` over `indexes` with the actual
/// committed-input `owner`, optionally framed by complete source
/// transactions and initialized from `bootstrap`.
fn plugin_query(
    definition: &ContinuousQueryDefinition,
    indexes: Arc<dyn StateStore>,
    owner: Option<Arc<QuerySourceProgress>>,
    transactions: Option<SourceTransactionLimits>,
    bootstrap: Option<Arc<dyn SubscriberBootstrapProvider>>,
) -> Result<(plugins::PluginComponentProxy, QueryRows)> {
    plugin_query_bootstrapped(definition, indexes, owner, transactions, bootstrap, false)
}

/// As [`plugin_query`]; with `graph_bootstrap` the query bootstraps through
/// the graph's bootstrap lane (a paired provider on the source's `bootstrap`
/// input) instead of a bound provider, so it can also catch up.
fn plugin_query_bootstrapped(
    definition: &ContinuousQueryDefinition,
    indexes: Arc<dyn StateStore>,
    owner: Option<Arc<QuerySourceProgress>>,
    transactions: Option<SourceTransactionLimits>,
    bootstrap: Option<Arc<dyn SubscriberBootstrapProvider>>,
    graph_bootstrap: bool,
) -> Result<(plugins::PluginComponentProxy, QueryRows)> {
    let mut configuration = json!({
        "query": definition.query,
        "stream": definition.output_stream,
        "outboxCapacity": definition.outbox_capacity.get(),
        "volatile": indexes.durability().is_volatile(),
        "bootstrap": bootstrap.is_some() || graph_bootstrap,
    });
    if let Some(limits) = transactions {
        configuration["sourceTransactions"] = json!({
            "maxChanges": limits.max_changes, "maxBytes": limits.max_bytes,
            "maxDurationMs": limits.max_duration_ms,
        });
    }
    let mut query = query_plugin()?
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_continuous_model_query::QUERY_KIND
        })
        .context("indexed query factory")?
        .create_component_with_processing_resource(
            definition.id.clone(),
            configuration,
            scope(),
            &drasi_host_sdk::plugins::PluginProcessingResource::new(indexes),
            owner,
        )?;
    if let Some(provider) = bootstrap {
        query.bind_bootstrap_provider(Arc::new(plugins::PluginBootstrapResource(provider)))?;
    }
    let reader = query
        .output_readers()
        .ports()
        .get(&PortId::try_new("out")?)
        .and_then(|readers| readers.snapshot())
        .cloned()
        .context("query result snapshot reader")?;
    Ok((query, QueryRows::new(reader)))
}

fn query_definition(label: &str) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: ComponentBatch::GRAPH_ID.into(),
        id: id(label),
        query: "MATCH (n:items) RETURN n.id AS id,n.value AS value".into(),
        language: GraphQueryLanguage::Cypher,
        output_stream: output_stream(label),
        outbox_capacity: NonZeroUsize::new(32).expect("outbox"),
    }
}

/// A query's output stream, `<component ID>/out`, as the procedure reaction's
/// producer identities expect.
fn output_stream(label: &str) -> StreamId {
    stream(&format!("{}/out", id(label)))
}

/// Adds one query (named by its label), its capture reaction and its edges from
/// `source`, to `procedures` and to the capture.
fn query_branch(
    builder: ComponentBatchBuilder,
    label: &str,
    query: plugins::PluginComponentProxy,
    sender: mpsc::Sender<ChangeEnvelope>,
    input: Box<dyn PipeProvider>,
) -> Result<ComponentBatchBuilder> {
    let capture = format!("{label}-capture");
    Ok(builder
        .continuous_model(name(label), Box::new(query))
        .reaction(
            name(&capture),
            Box::new(Capture {
                descriptor: ComponentDescriptor::try_new(
                    id(&capture),
                    vec![PortDescriptor::new(
                        PortId::try_new("in")?,
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                sender,
            }),
        )
        .bind_stream(endpoint(label, "out"), output_stream(label))
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint(label, "in")),
            input,
        )
        .connect(
            EdgeDefinition::new(endpoint(label, "out"), endpoint("procedures", "in")),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )
        .connect(
            EdgeDefinition::new(endpoint(label, "out"), endpoint(&capture, "in")),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        ))
}

/// A `transactions` source owned by the single query `left`, initialized
/// by the coordinated bootstrap, with the procedure reaction on the query.
struct TrackedGraph {
    core: DrasiLib,
    owners: Vec<Arc<QuerySourceProgress>>,
    results: Vec<QueryRows>,
    outputs: Vec<mpsc::Receiver<ChangeEnvelope>>,
}

async fn tracked_graph(
    database: &Database,
    plugin_libraries: &[Arc<PluginLibrary>],
    path: &Path,
) -> Result<TrackedGraph> {
    let source_factory = plugin_libraries[0]
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_source_mysql::MYSQL_TRANSACTIONS_KIND
        })
        .context("transaction source")?
        .clone();
    let bootstrap = plugin_libraries[1]
        .bootstrap_factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_bootstrap_provider_mysql::MYSQL_COORDINATED_KIND
        })
        .context("transaction bootstrap")?;
    let reaction_factory = plugin_libraries[2]
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_reaction_storedproc_mysql::MYSQL_STOREDPROC_KIND
        })
        .context("transaction result reaction")?
        .clone();
    let mut settings = database.source_settings();
    settings["retention"] = json!("untilProcessed");
    let limits = source_limits(&settings)?;
    let names = ["left"];
    let mut reaction_settings = database.reaction_settings();
    reaction_settings["outputs"] = names
        .iter()
        .map(|name| {
            (
                (*name).to_owned(),
                json!({"component":id(name).as_str(),"port":"out"}),
            )
        })
        .collect::<serde_json::Map<_, _>>()
        .into();
    let reaction_settings_value = reaction_settings.clone();
    let owners = names
        .iter()
        .map(|name| {
            Ok(Arc::new(QuerySourceProgress::new(
                ComponentBatch::GRAPH_ID,
                id(name),
            )?))
        })
        .collect::<Result<Vec<_>>>()?;
    // The queries' RocksDB indexes also keep the source's port view, so the
    // source's progress is durable, as the tracked factory requires.
    let indexes: Arc<dyn StateStore> = Arc::new(drasi_state_store_rocksdb::testing::provider(path));
    let mut builder = ComponentBatch::builder();
    for (name, role, handle) in [
        (
            "indexes",
            ResourcePurpose::StateStore,
            QueryStateStoreResource::handle(ResourcePurpose::StateStore, indexes.clone()),
        ),
        (
            "settings",
            ResourcePurpose::SecretStore,
            ResourceHandle::new(
                ResourcePurpose::SecretStore,
                Arc::new(ConfigurationResolverResource(Arc::new(Settings {
                    source: settings.clone(),
                    reaction: reaction_settings.clone(),
                }))),
            ),
        ),
    ] {
        builder = builder
            .declare_resource(ResourceSpecification {
                id: resource(name),
                purpose: role,
                ownership: ResourceOwnership::Borrowed,
                binding: name.into(),
            })?
            .provide_resource(resource(name), handle)?;
    }
    let mut source = source_specification(&source_factory, &settings, json!({"stream":"changes"}))?;
    source.dependencies = BTreeMap::from([("source_progress".into(), vec![resource("indexes")])]);
    let reaction = storedproc::reaction_specification(&reaction_factory, &reaction_settings_value)?;
    builder = storedproc::declare_delivery(
        builder,
        &PathBuf::from(format!("{}-delivery", path.display())),
    )?;
    builder = builder
        .component(name("source"), source, source_factory)
        .component(name("procedures"), reaction, reaction_factory)
        .bind_stream(endpoint("source", "out"), stream("changes"));
    // The paired provider on the source's bootstrap input serves each query's
    // snapshot and catch-up through the graph.
    let provider = Arc::new(plugins::PluginBootstrapNodeFactory::new(bootstrap.clone()));
    builder = builder
        .component(
            name("provider"),
            provider.specification_from_config(id("provider"), json!({}).into())?,
            provider,
        )
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        );
    let mut results = Vec::new();
    let mut outputs = Vec::new();
    for (label, owner) in names.into_iter().zip(&owners) {
        let (query, rows) = plugin_query_bootstrapped(
            &query_definition(label),
            indexes.clone(),
            Some(owner.clone()),
            Some(limits),
            None,
            true,
        )?;
        results.push(rows);
        let (sender, receiver) = mpsc::channel(32);
        outputs.push(receiver);
        builder = query_branch(
            builder,
            label,
            query,
            sender,
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )?;
    }
    let core = DrasiLib::builder()
        .with_component_factories(crate::management_support::query_factories(query_factory())?)
        .with_id(INSTANCE)
        .with_allow_external_component_ids(true)
        .with_components(builder.build()?)
        .build()
        .await?;
    Ok(TrackedGraph {
        core,
        owners,
        results,
        outputs,
    })
}

async fn transactions(dynamic: bool) -> Result<()> {
    let mut database = Database::shared(false, false).await?;
    database.initialize().await?;
    database.sql("INSERT INTO items VALUES(2,'second')").await?;
    let plugin_libraries = libraries(dynamic)?;
    let path = tempfile::tempdir()?;
    let mut graph = tracked_graph(&database, &plugin_libraries, path.path()).await?;
    let mut committed = Vec::new();
    let mut transports = Vec::new();
    let proof = async {
        let inspector = graph.core.inspect_graph()?;
        tokio::time::timeout(Duration::from_secs(30), graph.core.start())
            .await
            .with_context(|| {
                format!(
                    "MySQL graph startup did not settle: {:?}",
                    inspector.snapshot().observed
                )
            })??;
        for query in &graph.results {
            let mut actual = rows(query).await?;
            actual.sort_by_key(Value::to_string);
            assert_eq!(
                actual,
                [
                    json!({"id":1,"value":"initial"}),
                    json!({"id":2,"value":"second"})
                ]
            );
        }
        graph.core.stop().await?;
        for output in &mut graph.outputs {
            while let Ok(initial) = output.try_recv() {
                for operation in initial.changes().operations() {
                    assert!(
                        matches!(operation, ChangeOperation::Added { .. }),
                        "initial snapshot must not invent mutations"
                    );
                }
            }
        }
        graph.core.start().await?;
        let mut heads = Vec::new();
        for result in &graph.results {
            heads.push(result.snapshot().await?.as_of_sequence);
        }
        database
            .sql(
                "BEGIN; UPDATE items SET value='final' WHERE id=1; \
            DELETE FROM items WHERE id=2; INSERT INTO items VALUES(3,'new'); COMMIT;",
            )
            .await?;
        let left = next(&mut graph.outputs[0]).await?;
        assert_eq!(
            left.changes().operations().len(),
            3,
            "one transaction must remain one query envelope"
        );
        assert_eq!(
            graph.results[0].snapshot().await?.as_of_sequence,
            heads[0] + 1
        );
        for output in &mut graph.outputs {
            assert!(
                tokio::time::timeout(Duration::from_millis(100), output.recv())
                    .await
                    .is_err(),
                "whole-transaction rewind repeated committed effects"
            );
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", "3")
            .await?;
        database
            .sql("BEGIN; DELETE FROM items; ROLLBACK; UPDATE items SET value='barrier' WHERE id=3")
            .await?;
        for (index, output) in graph.outputs.iter_mut().enumerate() {
            assert_eq!(next(output).await?.changes().operations().len(), 1);
            assert_eq!(
                graph.results[index].snapshot().await?.as_of_sequence,
                heads[index] + 2
            );
        }
        for owner in &graph.owners {
            let state = owner.snapshot();
            assert!(state.persistent && state.bootstrap_complete && state.recovered);
            transports.push(state.transport_sequences[&stream("changes")]);
        }
        for query in &graph.results {
            committed.push(query.snapshot().await?.as_of_sequence);
        }
        Result::<()>::Ok(())
    }
    .await;
    let cleanup = graph
        .core
        .shutdown()
        .await
        .result
        .map_err(anyhow::Error::from);
    drop(graph);
    combine("first MySQL transaction graph", [proof, cleanup])?;
    database
        .sql("UPDATE items SET value='offline' WHERE id=1")
        .await?;
    let mut recovered = tracked_graph(&database, &plugin_libraries, path.path()).await?;
    let proof = async {
        tokio::time::timeout(Duration::from_secs(30), recovered.core.start()).await??;
        for (index, output) in recovered.outputs.iter_mut().enumerate() {
            assert_eq!(
                next(output).await?.changes().operations().len(),
                1,
                "cold owner reconstruction must replay only the missed committed transaction"
            );
            assert_eq!(
                recovered.results[index].snapshot().await?.as_of_sequence,
                committed[index] + 1
            );
            assert!(rows(&recovered.results[index])
                .await?
                .contains(&json!({"id":1,"value":"offline"})));
            let state = recovered.owners[index].snapshot();
            assert!(state.persistent && state.bootstrap_complete && state.recovered);
            assert!(state.transport_sequences[&stream("changes")] > transports[index]);
            assert!(
                tokio::time::timeout(Duration::from_millis(100), output.recv())
                    .await
                    .is_err(),
                "cold reconstruction repeated a snapshot or completed transaction"
            );
        }
        database
            .expect_count("SELECT COUNT(*) FROM audit", "5")
            .await?;
        Result::<()>::Ok(())
    }
    .await;
    let cleanup = recovered
        .core
        .shutdown()
        .await
        .result
        .map_err(anyhow::Error::from);
    drop(recovered);
    let sessions = database.expect_count(
        "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='root' AND ID<>CONNECTION_ID()", "0",
    ).await;
    let removed = database.cleanup();
    combine(
        "recovered MySQL transaction graph",
        [proof, cleanup, sessions, removed],
    )
}

async fn strict_history(dynamic: bool, schema_change: bool) -> Result<()> {
    // Purging the binary logs needs a server of its own.
    let mut database = if schema_change {
        Database::shared(false, false).await?
    } else {
        Database::new().await?
    };
    database.initialize().await?;
    let plugin_libraries = libraries(dynamic)?;
    let path = tempfile::tempdir()?;
    let mut graph = tracked_graph(&database, &plugin_libraries, path.path()).await?;
    let proof = async {
        tokio::time::timeout(Duration::from_secs(30), graph.core.start()).await??;
        database
            .sql("UPDATE items SET value='committed' WHERE id=1")
            .await?;
        next(&mut graph.outputs[0]).await?;
        assert_eq!(
            rows(&graph.results[0]).await?,
            [json!({"id":1,"value":"committed"})]
        );
        Result::<()>::Ok(())
    }
    .await;
    let cleanup = graph
        .core
        .shutdown()
        .await
        .result
        .map_err(anyhow::Error::from);
    drop(graph);
    combine("MySQL checkpoint before history change", [proof, cleanup])?;
    if schema_change {
        // A selected key type change is incompatible with the committed
        // cursor's binding (non-key column changes are not).
        database
            .sql("ALTER TABLE items MODIFY id BIGINT NOT NULL")
            .await?;
    } else {
        database.sql("FLUSH BINARY LOGS").await?;
        let current = database.sql("SHOW BINARY LOG STATUS").await?;
        let file = current
            .split('\t')
            .next()
            .context("owned binlog filename")?;
        anyhow::ensure!(
            file.strip_prefix("mysql-bin.").is_some_and(
                |suffix| !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
            ),
            "unexpected owned fixture binlog filename"
        );
        database
            .sql(&format!("PURGE BINARY LOGS TO '{file}'"))
            .await?;
    }
    let recovered = tracked_graph(&database, &plugin_libraries, path.path()).await?;
    // The query's catch-up finds the changed history and fails the strict
    // query. The source, with no subscriber position to resume from, starts
    // without replication: the start never hangs. (Here the source's
    // progress is the failed query's own, so it then fails too.)
    let start = tokio::time::timeout(Duration::from_secs(30), recovered.core.start()).await;
    let proof = async {
        anyhow::ensure!(start.is_ok(), "the instance start hung");
        let query = recovered
            .core
            .graph_control()?
            .component_handle_by_id(&id("left"))?;
        let failure = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(failure) = query.observed()?.failure {
                    return Result::<_>::Ok(failure);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .context("changed history must not silently resume")??;
        let message = format!("{failure:?}");
        let expected = if schema_change {
            "source schema changed incompatibly"
        } else {
            "requires an explicit reset under Strict recovery"
        };
        anyhow::ensure!(message.contains(expected), "{message}");
        anyhow::ensure!(
            recovered.owners[0].snapshot().reset_generation == 0,
            "strict recovery reset retained data"
        );
        Ok(())
    }
    .await;
    let cleanup = recovered
        .core
        .shutdown()
        .await
        .result
        .map_err(anyhow::Error::from);
    drop(recovered);
    let sessions = database.expect_count(
        "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='root' AND ID<>CONNECTION_ID()","0",
    ).await;
    let removed = database.cleanup();
    combine(
        "MySQL strict changed-history recovery",
        [proof, cleanup, sessions, removed],
    )
}

fn combine<const N: usize>(operation: &str, outcomes: [Result<()>; N]) -> Result<()> {
    let errors: Vec<_> = outcomes.into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(drasi_lib::error::OperationFailures::new(operation, errors).into())
    }
}

async fn untracked(dynamic: bool, transactions: bool) -> Result<()> {
    // Without transactions the test also runs the procedure lifecycle, which
    // kills the reaction's sessions, on a server of its own.
    let mut database = if transactions {
        Database::shared(false, false).await?
    } else {
        Database::new().await?
    };
    database.initialize().await?;
    if !transactions {
        database
            .sql(
                "ALTER TABLE items ENGINE=MyISAM; \
            CREATE TABLE tx(id INT PRIMARY KEY,value VARCHAR(80) NOT NULL) ENGINE=InnoDB",
            )
            .await?;
    }
    let plugin_libraries = libraries(dynamic)?;
    let source_name = if transactions {
        drasi_source_mysql::MYSQL_UNTRACKED_TRANSACTIONS_KIND
    } else {
        drasi_source_mysql::MYSQL_CHANGES_KIND
    };
    let source_factory = plugin_libraries[0]
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == source_name)
        .context("untracked source")?
        .clone();
    let reaction_factory = plugin_libraries[2]
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_reaction_storedproc_mysql::MYSQL_STOREDPROC_KIND
        })
        .context("untracked output reaction")?
        .clone();
    let mut settings = database.source_settings();
    let settings_object = settings.as_object_mut().context("source settings")?;
    settings_object.remove("retention");
    settings["startFrom"] = json!("end");
    if !transactions {
        settings["tables"] = json!(["items", "tx"]);
    }
    let source = source_specification(&source_factory, &settings, json!({"stream":"changes"}))?;
    let path = tempfile::tempdir()?;
    // An untracked source has no committed position to recover a durable
    // query from, so its queries are volatile, and the procedure reaction
    // delivers their volatile outputs at least once.
    let mut reaction_settings = database.reaction_settings();
    reaction_settings["deliveryGuarantee"] = json!("atLeastOnce");
    let reaction = storedproc::reaction_specification(&reaction_factory, &reaction_settings)?;
    let mut builder =
        storedproc::declare_delivery(ComponentBatch::builder(), &path.path().join("delivery"))?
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
                    Arc::new(ConfigurationResolverResource(Arc::new(Settings {
                        source: settings,
                        reaction: reaction_settings,
                    }))),
                ),
            )?
            .component(name("source"), source, source_factory)
            .component(name("procedures"), reaction, reaction_factory.clone())
            .bind_stream(endpoint("source", "out"), stream("changes"));
    let indexes: Arc<dyn StateStore> = Arc::new(InMemoryStateStore);
    let mut results = Vec::new();
    let mut outputs = Vec::new();
    for label in ["left", "right"] {
        let mut definition = query_definition(label);
        definition.query = "MATCH (n) RETURN n.id AS id,n.value AS value".into();
        // A volatile query takes no `sourceTransactions` (they need atomic
        // publication on a persistent store); the transaction source's own
        // framing still makes one envelope of each transaction.
        let (query, rows) = plugin_query(&definition, indexes.clone(), None, None, None)?;
        results.push(rows);
        let (sender, receiver) = mpsc::channel(32);
        outputs.push(receiver);
        builder = query_branch(
            builder,
            label,
            query,
            sender,
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )?;
    }
    let core = DrasiLib::builder()
        .with_component_factories(crate::management_support::query_factories(query_factory())?)
        .with_id(INSTANCE)
        .with_allow_external_component_ids(true)
        .with_components(builder.build()?)
        .build()
        .await?;
    let proof = async {
        tokio::time::timeout(Duration::from_secs(30),core.start()).await??;
        for query in &results { assert!(rows(query).await?.is_empty(),"untracked streaming must not invent an initial snapshot"); }
        database.sql(if transactions {
            "BEGIN; INSERT INTO items VALUES(100,'first'),(101,'second'); COMMIT;"
        } else {
            "BEGIN; INSERT INTO tx VALUES(999,'must roll back'); INSERT INTO items VALUES(100,'first'),(101,'second'); ROLLBACK;"
        }).await?;
        let mut actual_input = None;
        for output in &mut outputs {
            for _ in 0..if transactions { 1 } else { 2 } {
                let envelope = next(output).await?;
                assert_eq!(envelope.changes().operations().len(),if transactions { 2 } else { 1 });
                if !transactions && actual_input.is_none() { actual_input = Some(envelope); }
            }
        }
        for query in &results {
            let mut actual = rows(query).await?;
            actual.sort_by_key(Value::to_string);
            assert_eq!(actual,[json!({"id":100,"value":"first"}),json!({"id":101,"value":"second"})]);
        }
        database.expect_count("SELECT COUNT(*) FROM audit","4").await?;
        database.sql("BEGIN; UPDATE items SET value='changed' WHERE id=100; DELETE FROM items WHERE id=101; COMMIT").await?;
        for output in &mut outputs {
            for _ in 0..if transactions { 1 } else { 2 } {
                let envelope = next(output).await?;
                assert_eq!(envelope.changes().operations().len(),if transactions { 2 } else { 1 });
            }
            assert!(tokio::time::timeout(Duration::from_millis(100),output.recv()).await.is_err());
        }
        database.expect_count("SELECT COUNT(*) FROM audit","8").await?;
        assert_eq!(database.sql("SELECT query_id,id,value FROM effects ORDER BY query_id,id").await?,
            "left\t100\tchanged\nright\t100\tchanged");
        for query in &results { assert_eq!(rows(query).await?,[json!({"id":100,"value":"changed"})]); }
        if actual_input.is_some() {
            storedproc::procedure_lifecycle(&database, &reaction_factory).await?;
            identity::rotation(&reaction_factory).await?;
        }
        Result::<()>::Ok(())
    }.await;
    let cleanup = core.shutdown().await.result.map_err(anyhow::Error::from);
    let sessions = database.expect_count(
        "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='root' AND ID<>CONNECTION_ID()","0",
    ).await;
    let removed = database.cleanup();
    combine("untracked MySQL graph", [proof, cleanup, sessions, removed])
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_single_transactions_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        transactions(dynamic).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_single_transactions_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        transactions(dynamic).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_strict_history_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        for schema_change in [false, true] {
            strict_history(dynamic, schema_change).await?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_strict_history_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        for schema_change in [false, true] {
            strict_history(dynamic, schema_change).await?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_untracked_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        for transactions in [false, true] {
            untracked(dynamic, transactions).await.with_context(|| {
                format!("untracked transactions={transactions}, dynamic={dynamic}")
            })?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_untracked_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        for transactions in [false, true] {
            untracked(dynamic, transactions).await.with_context(|| {
                format!("untracked transactions={transactions}, dynamic={dynamic}")
            })?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn mysql_storedproc_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        storedproc::proofs(dynamic).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and rebuilt MySQL libraries"]
async fn mysql_storedproc_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        storedproc::proofs(dynamic).await?;
    }
    Ok(())
}
