// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::lifecycle_ctx;

use super::*;
use drasi_core::graph::InMemoryStateStore;
use drasi_core::models::{Element, ElementValue, SourceChange};
use drasi_lib::DrasiLib;
use drasi_plugin_sdk::{PluginComponent, PluginSource};
use drasi_postgres_common::capture::changes::ChangePosition;
use futures::{StreamExt, TryStreamExt};
use serde_json::{json, Value};

const INSTANCE: &str = "postgres-plugin-libraries";

struct Ingress {
    descriptor: ComponentDescriptor,
    receiver: tokio::sync::mpsc::Receiver<OutputEnvelope>,
}
#[async_trait::async_trait]
impl Component for Ingress {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<Value> {
        Ok(json!({}))
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait::async_trait]
impl Source for Ingress {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        Ok(self.receiver.recv().await)
    }
}

async fn changes_graph(
    plugins: &libraries::Plugins,
    database: &Database,
    persistent: Option<&Path>,
    coordinated: bool,
) -> Result<(
    DrasiLib,
    Arc<QuerySourceProgress>,
    QueryResults,
    tokio::sync::mpsc::Receiver<InputEnvelope>,
)> {
    let changes_settings = if coordinated {
        coordinated_config(&database.config)
    } else {
        database.config.clone()
    };
    let progress = Arc::new(QuerySourceProgress::new(
        ComponentBatch::GRAPH_ID,
        component_id(46),
    )?);
    let indexes: Arc<dyn StateStore> = match persistent {
        Some(path) => libraries::indexes(path)?,
        None => Arc::new(InMemoryStateStore),
    };
    // A persistent source keeps its progress in the query's store, as a
    // shared state store of a definition does.
    let source_progress = persistent.map(|_| indexes.clone());
    let mut query = PluginQuery {
        instance: INSTANCE.into(),
        progress: Some(progress.clone()),
        ..PluginQuery::new(
            component_id(46),
            ComponentBatch::GRAPH_ID,
            "MATCH (n:person) RETURN n.id AS id, n.name AS name",
            "results",
            16,
        )
    }
    .create(indexes)?;
    if coordinated {
        query = query.with_lane()?;
    }
    let results = query.results();
    let (reaction, received) = drasi_lib::application::ApplicationReaction::channel(
        component_id(101).clone(),
        QueryChangeCodec::schema().descriptor().clone(),
        size(8),
    )?;
    let factory = plugins
        .source
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_source_postgres::POSTGRES_CHANGES_KIND
        })
        .context("plain row factory")?
        .clone();
    let store = ResourceId::try_new("store")?;
    let settings = ResourceId::try_new("settings")?;
    let specification = ComponentSpecification {
        descriptor: factory.metadata().descriptor(component_id(77))?,
        role: ComponentRole::Source,
        completion: None,
        implementation: factory.descriptor().implementation.clone(),
        configuration_version: 1,
        configuration: BTreeMap::from([
            (
                "stream".into(),
                ConfigurationValue::Literal(json!("changes")),
            ),
            (
                "persistent".into(),
                ConfigurationValue::Literal(json!(persistent.is_some())),
            ),
            (
                "coordinatedSnapshot".into(),
                ConfigurationValue::Literal(json!(coordinated)),
            ),
        ])
        .into_iter()
        .chain(
            settings_fields(&changes_settings, &settings)
                .into_iter()
                .map(|(key, value)| (key.into(), value)),
        )
        .collect(),
        // The source's progress is its own port view, kept in the store when
        // the source is persistent.
        dependencies: source_progress
            .iter()
            .map(|_| {
                (
                    drasi_source_postgres::PROGRESS_DEPENDENCY.into(),
                    vec![store.clone()],
                )
            })
            .collect(),
    };
    let mut builder = ComponentBatch::builder();
    if let Some(source_progress) = source_progress {
        builder = builder
            .declare_resource(ResourceSpecification {
                id: store.clone(),
                purpose: ResourcePurpose::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: "store".into(),
            })?
            .provide_resource(
                store,
                QueryStateStoreResource::handle(ResourcePurpose::StateStore, source_progress),
            )?;
    }
    if coordinated {
        let (provider, node, pairing) = paired_node(
            drasi_bootstrap_provider_postgres::POSTGRES_COORDINATED_CHANGES_KIND,
            &component_id(77),
        )?;
        builder = builder
            .component(
                drasi_lib::graph::ComponentName::try_new("provider")
                    .expect("provider component name"),
                provider,
                node,
            )
            .connect(pairing, Box::new(BoundedPipeConfig { capacity: 8 }));
    }
    let batch = builder
        .declare_resource(ResourceSpecification {
            id: settings.clone(),
            purpose: ResourcePurpose::SecretStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "settings".into(),
        })?
        .provide_resource(
            settings,
            ResourceHandle::new(
                ResourcePurpose::SecretStore,
                Arc::new(ConfigurationResolverResource(Arc::new(Settings(json!(
                    database.config.password
                ))))),
            ),
        )?
        .component(
            drasi_lib::graph::ComponentName::try_new("source").expect("source component name"),
            specification,
            factory,
        )
        .continuous_model(
            drasi_lib::graph::ComponentName::try_new("query").expect("query component name"),
            Box::new(query.into_component()),
        )
        .reaction(
            drasi_lib::graph::ComponentName::try_new("reaction").expect("reaction component name"),
            Box::new(reaction),
        )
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
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_component_factories(crate::management_support::query_factories(
            plugin_query_factory()?,
        )?)
        .with_id(INSTANCE)
        .with_components(batch)
        .build()
        .await?;
    let started = async {
        core.start().await?;
        for name in ["source", "query", "reaction"] {
            tokio::time::timeout(
                Duration::from_secs(10),
                core.graph_control()?
                    .component_handle_by_name(
                        &ComponentName::try_new(name).expect("fixture component name"),
                    )?
                    .wait_started(),
            )
            .await??;
        }
        Result::<()>::Ok(())
    }
    .await;
    if let Err(error) = started {
        core.shutdown()
            .await
            .result
            .context("plain PostgreSQL graph cleanup")?;
        return Err(error);
    }
    Ok((core, progress, results, received))
}

async fn receive(receiver: &mut tokio::sync::mpsc::Receiver<InputEnvelope>) -> Result<Value> {
    let output = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
        .await?
        .context("closed row receiver")?;
    let operation = output
        .envelope
        .changes()
        .operations()
        .first()
        .context("missing row result")?;
    Ok(match operation {
        ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } => {
            QueryChangeCodec::row_values_to_json(&QueryChangeCodec::decode_row(after)?.values)
        }
        other => anyhow::bail!("unexpected row result {other:?}"),
    })
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn plain_changes_support_memory_queries_without_transaction_settings() -> Result<()> {
    for dynamic in [false, true] {
        let plugins = libraries::plugins(dynamic)?;
        let mut database = Database::new().await?;
        // A managed slot: the volatile row source creates its own.
        database.config.slot_ownership = drasi_source_postgres::SlotOwnership::Managed;
        database.config.slot_name = None;
        database.config.start_lsn = None;
        let (core, progress, results, mut received) =
            changes_graph(&plugins, &database, None, false).await?;
        database
            .client()
            .batch_execute(
                "BEGIN; INSERT INTO person VALUES(1,'first'); UPDATE person SET name='middle';
             UPDATE person SET name='last'; COMMIT;",
            )
            .await?;
        for name in ["first", "middle", "last"] {
            assert_eq!(receive(&mut received).await?, json!({"id":1,"name":name}));
        }
        assert_eq!(results.snapshot()?.rows.len(), 1);
        let state = progress.snapshot();
        assert!(!state.persistent);
        assert_eq!(state.transport_sequences[&StreamId::try_new("changes")?], 3);
        let position: ChangePosition = serde_json::from_slice(
            state.checkpoints[&SourceProgressKey::Source(component_id(77).clone())]
                .source_position
                .as_ref()
                .context("volatile row position")?,
        )?;
        assert_eq!(position.sequence, 3);
        // The source created its managed slot, named from its identity.
        let slot: String = database
            .client()
            .query_one(
                "SELECT slot_name FROM pg_replication_slots WHERE slot_name LIKE 'drasi\\_%'",
                &[],
            )
            .await?
            .get(0);
        database
            .wait_slot_feedback(&slot, position.feedback_lsn())
            .await?;
        let retired: bool = database.client().query_one(
            "SELECT pg_terminate_backend(active_pid) FROM pg_replication_slots WHERE slot_name=$1", &[&slot],
        ).await?.get(0);
        assert!(retired);
        database
            .client()
            .batch_execute("INSERT INTO person VALUES(2,'after reconnect')")
            .await?;
        assert_eq!(
            receive(&mut received).await?,
            json!({"id":2,"name":"after reconnect"})
        );
        assert_eq!(results.snapshot()?.rows.len(), 2);
        core.shutdown().await.result?;
        drop((core, results, received));
        database.shutdown().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn plain_changes_bootstrap_and_resume_persistent_queries() -> Result<()> {
    let plugins = libraries::plugins(true)?;
    let database = Database::new().await?;
    database
        .client()
        .batch_execute("INSERT INTO person VALUES(1,'snapshot')")
        .await?;
    let path = tempfile::tempdir()?;
    let (core, progress, results, mut received) =
        changes_graph(&plugins, &database, Some(path.path()), true).await?;
    assert_eq!(results.snapshot()?.rows.len(), 1);
    let slot = snapshot::managed_slot(&database).await?;
    database
        .client()
        .batch_execute("BEGIN; UPDATE person SET name='one'; UPDATE person SET name='two'; COMMIT;")
        .await?;
    assert_eq!(receive(&mut received).await?, json!({"id":1,"name":"one"}));
    assert_eq!(receive(&mut received).await?, json!({"id":1,"name":"two"}));
    core.shutdown().await.result?;
    drop((core, progress, results, received));
    database
        .client()
        .batch_execute("UPDATE person SET name='offline'")
        .await?;
    let (core, _progress, results, mut received) =
        changes_graph(&plugins, &database, Some(path.path()), true).await?;
    assert_eq!(snapshot::managed_slot(&database).await?, slot);
    assert_eq!(
        receive(&mut received).await?,
        json!({"id":1,"name":"offline"})
    );
    assert_eq!(results.snapshot()?.rows.len(), 1);
    core.shutdown().await.result?;
    drop((core, results, received));
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn plain_change_restart_replays_only_the_unhandled_postgres_transaction_suffix() -> Result<()>
{
    let database = Database::new().await?;
    let path = tempfile::tempdir()?;
    for restart in [false, true] {
        let progress = Arc::new(QuerySourceProgress::new("row-replay", component_id(46))?);
        let mut query = PluginQuery {
            progress: Some(progress.clone()),
            ..PluginQuery::new(
                component_id(46),
                "row-replay",
                "MATCH (n:person) RETURN n.id AS id,n.name AS name",
                "results",
                16,
            )
        }
        .create(libraries::indexes(path.path())?)?;
        query.start(&lifecycle_ctx::start()).await?;
        let mut source = drasi_source_postgres::PostgresChangesSource::new(
            component_id(77),
            StreamId::try_new("changes")?,
            database.config.clone(),
            SourceProgressReader::from(progress.clone()).read_only(),
            false,
            true,
        )?;
        source.start(&mut lifecycle_ctx::plugin_start()).await?;
        if !restart {
            database
                .client()
                .batch_execute("INSERT INTO person VALUES(1,'first'),(2,'remaining')")
                .await?;
        }
        let row = tokio::time::timeout(Duration::from_secs(8), source.next())
            .await??
            .context("row")?;
        let expected = if restart { 2 } else { 1 };
        let raw = GraphChangeCodec::source_metadata(&row.envelope)?.context("source metadata")?;
        assert_eq!(raw.sequence, Some(expected));
        let outputs = query
            .transform(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in")?,
                envelope: row.envelope,
            })
            .await?;
        query.delivery_completed(&outputs).await?;
        assert_eq!(rows(&query).len(), expected as usize);
        let state = progress.snapshot();
        let position: ChangePosition = serde_json::from_slice(
            state.checkpoints[&SourceProgressKey::Source(component_id(77).clone())]
                .source_position
                .as_ref()
                .context("cursor")?,
        )?;
        if restart {
            assert!(position.complete());
            database.wait_feedback(position.commit_lsn).await?;
        } else {
            assert!(!position.complete());
            assert_eq!(database.feedback().await?, start_lsn(&database.config));
        }
        source.stop(&lifecycle_ctx::plugin_stop()).await?;
        query.stop(&lifecycle_ctx::stop()).await?;
    }
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn plain_change_reconnect_keeps_queued_work_and_replays_from_the_actual_partial_cursor(
) -> Result<()> {
    let database = Database::new().await?;
    let path = tempfile::tempdir()?;
    let progress = Arc::new(QuerySourceProgress::new("row-reconnect", component_id(46))?);
    let mut query = PluginQuery {
        progress: Some(progress.clone()),
        ..PluginQuery::new(
            component_id(46),
            "row-reconnect",
            "MATCH (n:person) RETURN n.id AS id,n.name AS name",
            "results",
            16,
        )
    }
    .create(libraries::indexes(path.path())?)?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut source = drasi_source_postgres::PostgresChangesSource::new(
        component_id(77),
        StreamId::try_new("changes")?,
        database.config.clone(),
        SourceProgressReader::from(progress.clone()).read_only(),
        false,
        true,
    )?;
    source.start(&mut lifecycle_ctx::plugin_start()).await?;
    database
        .client()
        .batch_execute("INSERT INTO person VALUES(1,'one'),(2,'two'),(3,'three')")
        .await?;
    let first = tokio::time::timeout(Duration::from_secs(5), source.next())
        .await??
        .context("first row")?;
    let output = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: first.envelope,
        })
        .await?;
    query.delivery_completed(&output).await?;
    let held = tokio::time::timeout(Duration::from_secs(5), source.next())
        .await??
        .context("queued row")?;
    let old_pid: i32 = database
        .client()
        .query_one(
            "SELECT active_pid FROM pg_replication_slots WHERE slot_name='live_slot'",
            &[],
        )
        .await?
        .get(0);
    assert!(database
        .client()
        .query_one("SELECT pg_terminate_backend($1)", &[&old_pid])
        .await?
        .get::<_, bool>(0));
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let pid: Option<i32> = database
                .client()
                .query_one(
                    "SELECT active_pid FROM pg_replication_slots WHERE slot_name='live_slot'",
                    &[],
                )
                .await?
                .get(0);
            if pid.is_some_and(|pid| pid != old_pid) {
                return Result::<()>::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    assert_eq!(
        database.feedback().await?,
        start_lsn(&database.config),
        "a queued suffix is not completion"
    );
    let output = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: held.envelope,
        })
        .await?;
    query.delivery_completed(&output).await?;
    let mut replayed_second = false;
    for _ in 0..4 {
        let next = tokio::time::timeout(Duration::from_secs(5), source.next())
            .await??
            .context("reconnected row")?;
        let metadata =
            GraphChangeCodec::source_metadata(&next.envelope)?.context("row metadata")?;
        let logical = metadata.sequence.context("logical sequence")?;
        let replayed: ChangePosition = serde_json::from_slice(
            metadata
                .source_position
                .as_deref()
                .context("replayed position")?,
        )?;
        let output = query
            .transform(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in")?,
                envelope: next.envelope,
            })
            .await?;
        if replayed.offset == Some(1) {
            replayed_second = true;
            // A reconnect keeps the numbering: a replayed row is numbered
            // above everything sent before.
            assert!(logical > 3, "replayed row numbered {logical}");
            assert!(
                output.is_empty(),
                "queued duplicate must not repeat the query effect"
            );
        }
        query.delivery_completed(&output).await?;
        let committed: ChangePosition = serde_json::from_slice(
            progress.snapshot().checkpoints[&SourceProgressKey::Source(component_id(77).clone())]
                .source_position
                .as_deref()
                .context("committed position")?,
        )?;
        if replayed_second && committed.complete() {
            break;
        }
    }
    assert!(replayed_second);
    assert_eq!(rows(&query).len(), 3);
    let position: ChangePosition = serde_json::from_slice(
        progress.snapshot().checkpoints[&SourceProgressKey::Source(component_id(77).clone())]
            .source_position
            .as_ref()
            .context("complete cursor")?,
    )?;
    assert!(position.complete());
    database.wait_feedback(position.feedback_lsn()).await?;
    source.stop(&lifecycle_ctx::plugin_stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn standalone_snapshot_needs_only_select_privileges_and_no_wal_or_slot() -> Result<()> {
    let container = postgres().start(FIXTURE_SOURCE).await?;
    let mut config = tokio_postgres::Config::new();
    config
        .host(container.container().get_host().await?.to_string())
        .port(container.port())
        .dbname("postgres")
        .user("postgres")
        .password(POSTGRES_PASSWORD);
    let (client, connection) = config.connect(NoTls).await?;
    let mut driver = Some(tokio::spawn(connection));
    client.batch_execute(
        "CREATE DOMAIN short_label AS text;
         CREATE TABLE initial(id INTEGER PRIMARY KEY,label short_label,optional TEXT,items INTEGER[],data JSONB);
         INSERT INTO initial VALUES(1,'007',NULL,ARRAY[1,NULL,3],'{\"ready\":true}');
         CREATE TABLE keyless(name TEXT); INSERT INTO keyless VALUES('same'),('same');
         CREATE ROLE snapshot_reader LOGIN PASSWORD 'snapshot' NOREPLICATION;
         GRANT SELECT ON initial,keyless TO snapshot_reader;"
    ).await?;
    let wal: String = client.query_one("SHOW wal_level", &[]).await?.get(0);
    assert_eq!(wal, "replica");
    for dynamic in [false, true] {
        let plugins = libraries::plugins(dynamic)?;
        let factory = plugins
            .bootstrap
            .bootstrap_factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref()
                    == drasi_bootstrap_provider_postgres::POSTGRES_SNAPSHOT_KIND
            })
            .context("standalone snapshot factory")?;
        let mut settings = json!({
                "host":container.container().get_host().await?.to_string(),"port":container.port(),
                "database":"postgres","user":"snapshot_reader","password":"snapshot",
                "tables":["initial","keyless"],"maxTables":8,"maxProtocolBytes":65536,
                "ioTimeoutMs":5000,"maxDurationMs":10000,"sslMode":"disable"
        });
        let create = |settings: Value, graph: &str| {
            factory.create_provider(
                component_id(46),
                settings,
                Some(libraries::scope(graph)),
                None,
                // The source and stream a graph relation would supply.
                drasi_plugin_sdk::BootstrapSession::new(
                    Some(drasi_plugin_sdk::ServedSource {
                        source: component_id(818),
                        stream: StreamId::try_new("external/out").expect("stream"),
                    }),
                    None,
                ),
            )
        };
        let provider = create(settings.clone(), "standalone")?;
        provider.prepare().await?;
        let snapshot = provider.snapshot().await?;
        assert!(snapshot.watermarks.is_empty());
        let envelopes = snapshot.changes.try_collect::<Vec<_>>().await?;
        assert_eq!(envelopes.len(), 3);
        let changes = envelopes
            .iter()
            .map(GraphChangeCodec::decode_changes)
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        assert_ne!(
            changes[1].reference(),
            changes[2].reference(),
            "keyless rows must not collapse"
        );
        let serialized = serde_json::to_value(&changes[0])?;
        let text = serialized.to_string();
        assert!(text.contains("007") && text.contains("ready"), "{text}");
        assert!(provider.complete_snapshot().await?.is_empty());
        assert!(provider.completion_state()?.is_none());
        provider.stop().await?;

        settings["tables"] = json!(["initial"]);
        let provider = create(settings.clone(), ComponentBatch::GRAPH_ID)?;
        let query = PluginQuery {
            instance: INSTANCE.into(),
            bootstrap: Some(provider),
            ..PluginQuery::new(
                component_id(46),
                ComponentBatch::GRAPH_ID,
                "MATCH (n:initial) RETURN n.id AS id,n.label AS label,n.optional AS optional,n.items AS items,n.data AS data",
                "results",
                8,
            )
        }
        .create(Arc::new(InMemoryStateStore))?;
        let results = query.results();
        let (sender, receiver) = tokio::sync::mpsc::channel(1);
        let ingress = Ingress {
            descriptor: ComponentDescriptor::try_new(
                component_id(818),
                vec![PortDescriptor::new(
                    PortId::try_new("out")?,
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?,
            receiver,
        };
        let (reaction, mut received) = drasi_lib::application::ApplicationReaction::channel(
            component_id(101).clone(),
            QueryChangeCodec::schema().descriptor().clone(),
            size(1),
        )?;
        let batch = ComponentBatch::builder()
            .source(
                drasi_lib::graph::ComponentName::try_new("external")
                    .expect("external component name"),
                Box::new(ingress),
            )
            .continuous_model(
                drasi_lib::graph::ComponentName::try_new("query").expect("query component name"),
                Box::new(query.into_component()),
            )
            .reaction(
                drasi_lib::graph::ComponentName::try_new("reaction")
                    .expect("reaction component name"),
                Box::new(reaction),
            )
            .bind_stream(
                endpoint(
                    &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000332")
                        .expect("fixture UUID"),
                    "out",
                ),
                StreamId::try_new("external/out")?,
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
                        &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000332")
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
        let core = DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_component_factories(crate::management_support::query_factories(
                plugin_query_factory()?,
            )?)
            .with_id(INSTANCE)
            .with_components(batch)
            .build()
            .await?;
        core.start().await?;
        tokio::time::timeout(
            Duration::from_secs(10),
            core.graph_control()?
                .component_handle_by_name(
                    &drasi_core::ComponentName::try_new("query").expect("fixture component name"),
                )?
                .wait_started(),
        )
        .await??;
        let snapshot = results.snapshot()?;
        let row = QueryChangeCodec::decode_row(
            snapshot.rows.values().next().context("initial query row")?,
        )?;
        assert_eq!(
            QueryChangeCodec::row_values_to_json(&row.values),
            json!({"id":1,"label":"007","optional":null,"items":[1,null,3],"data":"{\"ready\":true}"})
        );
        let SourceChange::Insert {
            element:
                Element::Node {
                    mut metadata,
                    mut properties,
                },
        } = changes[0].clone()
        else {
            anyhow::bail!("expected initial node");
        };
        let now: i64 = client
            .query_one(
                "SELECT floor(extract(epoch FROM clock_timestamp())*1000)::bigint",
                &[],
            )
            .await?
            .get(0);
        metadata.effective_from = u64::try_from(now)?;
        properties.insert("label", ElementValue::String("external update".into()));
        sender
            .send(OutputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("out")?,
                envelope: GraphChangeCodec::encode_change(
                    SourceChange::Update {
                        removed_properties: Default::default(),
                        element: Element::Node {
                            metadata,
                            properties,
                        },
                    },
                    StreamId::try_new("external/out")?,
                    1,
                    None,
                )?,
            })
            .await?;
        assert_eq!(
            receive(&mut received).await?["label"],
            "external update",
            "a standalone PostgreSQL snapshot must not invent a WAL watermark on another source"
        );
        core.shutdown().await.result?;
        drop(core);
        let provider = create(settings.clone(), "standalone")?;
        provider.prepare().await?;
        let mut old = provider.snapshot().await?.changes;
        old.next().await.context("initial old snapshot row")??;
        provider.stop().await?;
        provider.prepare().await?;
        let replacement = provider.snapshot().await?.changes;
        assert!(old.next().await.context("stale snapshot error")?.is_err());
        drop(old);
        assert_eq!(replacement.try_collect::<Vec<_>>().await?.len(), 1);
        assert!(provider.complete_snapshot().await?.is_empty());
        provider.stop().await?;
        provider.prepare().await?;
        drop(provider.snapshot().await?);
        assert!(
            provider.snapshot().await.is_err(),
            "dropped streams require cleanup"
        );
        provider.stop().await?;

        let mut missing = settings.clone();
        missing["tables"] = json!(["missing_table"]);
        let rejected = create(missing, "standalone")?;
        rejected.prepare().await?;
        assert!(
            rejected.snapshot().await.is_err(),
            "missing tables must not become empty success"
        );
        rejected.stop().await?;

        if dynamic {
            client
                .execute(
                    "INSERT INTO initial(id,label) VALUES(2,$1::text)",
                    &[&"large".repeat(2000)],
                )
                .await?;
            settings["maxProtocolBytes"] = json!(2048);
            let bounded = create(settings, "standalone")?;
            bounded.prepare().await?;
            let snapshot = bounded.snapshot().await?;
            assert!(snapshot.changes.try_collect::<Vec<_>>().await.is_err());
            assert!(bounded.complete_snapshot().await.is_err());
            bounded.stop().await?;
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let sessions: i64 = client
                    .query_one(
                        "SELECT count(*) FROM pg_stat_activity WHERE usename='snapshot_reader'",
                        &[],
                    )
                    .await?
                    .get(0);
                if sessions == 0 {
                    return Result::<()>::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
    }
    let slots: i64 = client
        .query_one("SELECT count(*) FROM pg_replication_slots", &[])
        .await?
        .get(0);
    assert_eq!(slots, 0);
    drop(client);
    match join_owned_worker(&mut driver, Duration::from_secs(5)).await? {
        WorkerCompletion::Completed(result) => result?,
        other => anyhow::bail!("admin driver did not complete: {other:?}"),
    }
    container.container().stop().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn temporary_exported_snapshot_preserves_configured_slot_and_imported_readers() -> Result<()>
{
    use drasi_postgres_common::capture::{connect, field};
    let database = Database::new().await?;
    database
        .client()
        .batch_execute("INSERT INTO person VALUES(1,'before snapshot')")
        .await?;
    let original = database.feedback().await?;
    let mut exporter = connect(&database.config).await?;
    let temporary = format!("snapshot_{}", uuid::Uuid::new_v4().simple());
    let rows = exporter
        .query_rows(
            format!(
                "CREATE_REPLICATION_SLOT {temporary} TEMPORARY LOGICAL pgoutput EXPORT_SNAPSHOT"
            ),
            database.config.max_protocol_bytes,
        )
        .await?;
    let [slot] = rows.as_slice() else {
        anyhow::bail!("missing exported snapshot");
    };
    assert_eq!(field(slot, 0)?, temporary);
    let boundary = field(slot, 1)?;
    let snapshot_name = field(slot, 2)?;
    assert!(snapshot_name
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'));
    let mut first = connect(&database.config).await?;
    let mut second = connect(&database.config).await?;
    for reader in [&mut first, &mut second] {
        reader.query_rows(
            format!("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET TRANSACTION SNAPSHOT '{snapshot_name}'"),
            database.config.max_protocol_bytes,
        ).await?;
    }
    database.client().batch_execute(
        "BEGIN; UPDATE person SET name='after snapshot' WHERE id=1; INSERT INTO person VALUES(2,'live'); COMMIT;"
    ).await?;
    drop(exporter);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let present: bool = database
                .client()
                .query_one(
                    "SELECT EXISTS(SELECT 1 FROM pg_replication_slots WHERE slot_name=$1)",
                    &[&temporary],
                )
                .await?
                .get(0);
            if !present {
                return Result::<()>::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    for reader in [&mut first, &mut second] {
        let rows = reader
            .query_rows(
                "SELECT id::text,name FROM person ORDER BY id".into(),
                database.config.max_protocol_bytes,
            )
            .await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(field(&rows[0], 0)?, "1");
        assert_eq!(field(&rows[0], 1)?, "before snapshot");
        reader
            .query_rows("COMMIT".into(), database.config.max_protocol_bytes)
            .await?;
    }
    drop((first, second));
    assert_eq!(
        database.feedback().await?,
        original,
        "temporary snapshots must not acknowledge the configured slot"
    );
    let path = tempfile::tempdir()?;
    let progress = progress();
    let mut query = query(path.path(), progress.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut settings = database.config.clone();
    settings.start_lsn = Some(boundary);
    let mut source = super::source(settings, progress)?;
    source.start(&lifecycle_ctx::start()).await?;
    let next = super::next(&mut source).await?;
    let changes = SourceTransactionCodec::decode(&next.envelope, limits(16))?.into_changes();
    assert_eq!(
        changes.len(),
        2,
        "configured slot must retain exactly the post-snapshot transaction"
    );
    source.stop(&lifecycle_ctx::stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}

/// A definition seeding a `drasi.source/postgres-changes` source that takes no
/// coordinated snapshot and names no bootstrap provider, with a query that
/// reads it: both start. The source starts only once its subscribers have,
/// so the query's input does not wait for it to run.
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn a_definition_starts_plain_changes_and_its_subscriber() -> Result<()> {
    let mut database = Database::new().await?;
    database.config.slot_ownership = drasi_source_postgres::SlotOwnership::Managed;
    database.config.slot_name = None;
    database.config.start_lsn = None;
    std::env::set_var("DRASI_TEST_POSTGRES_PASSWORD", POSTGRES_PASSWORD);
    let config = &database.config;
    let definition = json!({
        "version": 1,
        "instance": {"allowExternalComponentIds": true},
        "sources": {"people": {
            // A managed slot is named from the source's ID, which an
            // in-memory configuration store keeps only when it is written.
            "id": "00000000-0000-4000-8000-0000000000e1",
            "kind": drasi_source_postgres::POSTGRES_CHANGES_KIND,
            "config": {
                "host": config.host,
                "port": config.port,
                "database": config.database,
                "user": config.user,
                "password": "${env:DRASI_TEST_POSTGRES_PASSWORD}",
                "publication": config.publication,
                "tables": ["person"],
                "sslMode": "prefer",
            },
        }},
        "continuousModels": {"names": {
            "kind": "drasi.continuous-model/query",
            "inputs": ["people"],
            "config": {"query": "MATCH (n:person) RETURN n.id AS id, n.name AS name"},
        }},
    });
    let mut factories = FactoryRegistry::standard();
    PluginLibrary::from_definition(drasi_source_postgres::plugin()?)?
        .register_factories(&mut factories)?;
    PluginLibrary::from_definition(drasi_continuous_model_query::plugin()?)?
        .register_factories(&mut factories)?;
    let resources = drasi_host_sdk::management::HostManagementResources::new(
        &drasi_host_sdk::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    let core = DrasiLib::builder()
        .with_component_factories(factories)
        .with_management_resources(Arc::new(resources))
        .with_definition_yaml(&serde_json::to_string(&definition)?)
        .build()
        .await?;
    let started = tokio::time::timeout(Duration::from_secs(30), async {
        core.start().await?;
        for name in ["people", "names"] {
            core.graph_control()?
                .component_handle_by_name(&ComponentName::try_new(name)?)?
                .wait_started()
                .await?;
        }
        Result::<()>::Ok(())
    })
    .await;
    let outcome = match started {
        Ok(result) => result,
        Err(_) => Err(anyhow::anyhow!(
            "the source and its subscriber did not start: {:?}",
            core.graph_control()?.observed()
        )),
    };
    core.shutdown().await.result?;
    database.shutdown().await?;
    outcome
}
