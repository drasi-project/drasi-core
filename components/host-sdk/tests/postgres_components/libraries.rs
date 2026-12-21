// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Run `make build-test-plugins` before the dynamic cases, which call the
//! actual entry points of the three PostgreSQL libraries, not Rust
//! replacements.

use super::*;
use drasi_core::interface::FailureMode;
use drasi_host_sdk::plugins::{self, PluginDeliveryReactionProxy, PluginLibrary};
use drasi_lib::DrasiLib;
use drasi_plugin_sdk::{wire::Scope, DeliveryReactionMode};
use futures::StreamExt;
use serde_json::{json, Value};
use std::path::PathBuf;

const INSTANCE: &str = "postgres-plugin-libraries";
pub(super) const TIMEOUT: Duration = Duration::from_secs(20);

pub(super) struct Plugins {
    pub(super) source: Arc<PluginLibrary>,
    pub(super) bootstrap: Arc<PluginLibrary>,
    pub(super) reaction: Arc<PluginLibrary>,
}

fn load(package: &str) -> Result<Arc<PluginLibrary>> {
    let directory = match std::env::var_os("DRASI_PLUGIN_DIR") {
        Some(directory) => PathBuf::from(directory),
        // The staged libraries in the target directory, whichever profile
        // built this test (`make` uses `test-host-base`).
        None => std::env::current_exe()?
            .ancestors()
            .nth(3)
            .context("target directory")?
            .join("debug/plugins"),
    };
    let path = directory.join(format!(
        "{}{}{}",
        std::env::consts::DLL_PREFIX,
        package.replace('-', "_"),
        std::env::consts::DLL_SUFFIX,
    ));
    anyhow::ensure!(
        path.is_file(),
        "missing {}; run `make build-test-plugins` first",
        path.display()
    );
    plugins::load(path).map_err(anyhow::Error::from)
}

pub(super) fn plugins(dynamic: bool) -> Result<Plugins> {
    let plugins = if dynamic {
        Plugins {
            source: load("drasi-source-postgres")?,
            bootstrap: load("drasi-bootstrap-provider-postgres")?,
            reaction: load("drasi-reaction-storedproc-postgres")?,
        }
    } else {
        Plugins {
            source: PluginLibrary::from_definition(drasi_source_postgres::plugin()?)?,
            bootstrap: PluginLibrary::from_definition(drasi_bootstrap_provider_postgres::plugin()?)?,
            reaction: PluginLibrary::from_definition(drasi_reaction_storedproc_postgres::plugin()?)?,
        }
    };
    assert_eq!(
        plugins
            .source
            .factories()
            .iter()
            .map(|factory| factory.metadata().implementation.name.as_ref())
            .collect::<Vec<_>>(),
        [
            drasi_source_postgres::POSTGRES_TRANSACTIONS_KIND,
            drasi_source_postgres::POSTGRES_CHANGES_KIND
        ],
    );
    assert!(plugins.source.bootstrap_factories().is_empty());
    assert!(plugins.bootstrap.factories().is_empty());
    assert_eq!(
        plugins
            .bootstrap
            .bootstrap_factories()
            .iter()
            .map(|factory| factory.metadata().implementation.name.as_ref())
            .collect::<Vec<_>>(),
        [
            drasi_bootstrap_provider_postgres::POSTGRES_COORDINATED_KIND,
            drasi_bootstrap_provider_postgres::POSTGRES_SNAPSHOT_KIND,
            drasi_bootstrap_provider_postgres::POSTGRES_COORDINATED_CHANGES_KIND
        ],
    );
    assert_eq!(plugins.reaction.factories().len(), 1);
    assert!(plugins.reaction.bootstrap_factories().is_empty());
    assert_eq!(
        plugins.reaction.factories()[0].delivery_reaction_mode(),
        Some(DeliveryReactionMode::External)
    );
    Ok(plugins)
}

pub(super) fn scope(graph: &str) -> Scope {
    Scope {
        instance_id: INSTANCE.into(),
        graph_id: graph.into(),
        generation: 1,
    }
}

pub(super) fn indexes(path: &Path) -> Result<Arc<dyn StateStore>> {
    Ok(Arc::new(RocksDbGraphStateStore::new(
        path,
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
        ),
    )))
}

pub(super) fn options() -> DeliveryOptions {
    DeliveryOptions {
        scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
        max_streams: size(4),
        receipts_per_stream: size(4),
    }
}

pub(super) fn reaction_inputs() -> Result<Vec<InputBinding>> {
    Ok(vec![InputBinding {
        input_port: PortId::try_new("in")?,
        output: OutputEndpoint::new(component_id(46), PortId::try_new("out")?),
        stream: StreamId::try_new("results")?,
    }])
}

pub(super) fn reaction_settings(database: &Database) -> Value {
    let connection = &database.config;
    let mut settings = json!({
        "host": connection.host, "port": connection.port,
        "database": connection.database, "user": connection.user, "password": connection.password,
        "sslMode": if connection.ssl_mode() == TlsMode::Require { "require" } else { "disable" },
        "commandTimeoutMs": 5000, "connectTimeoutMs": 5000, "shutdownTimeoutMs": 5000,
        "defaultTemplate": {
            "added": {"template": "CALL live_upsert('ADD', {{param after.id}}, {{param after.name}})"},
            "updated": {"template": "CALL live_upsert('UPDATE', {{param after.id}}, {{param after.name}})"},
            "deleted": {"template": "CALL live_delete({{param before.id}}, {{param before.name}})"}
        }
    });
    if let Some(ca) = &database.config.tls_ca_pem {
        settings["tlsCaPem"] = json!(ca);
    }
    settings
}

pub(super) async fn prepare_destination(database: &Database) -> Result<()> {
    database
        .client()
        .batch_execute(
            "CREATE TABLE mirrored(id INTEGER PRIMARY KEY, name TEXT NOT NULL);
         CREATE TABLE calls(operation TEXT NOT NULL, id INTEGER NOT NULL, name TEXT NOT NULL);
         CREATE TABLE failure_gate(enabled BOOLEAN NOT NULL, failed_id INTEGER NOT NULL);
         INSERT INTO failure_gate VALUES (false, 2);
         CREATE PROCEDURE live_upsert(op TEXT, row_id INTEGER, row_name TEXT)
         LANGUAGE plpgsql AS $$
         BEGIN
           IF (SELECT enabled AND failed_id=row_id FROM failure_gate) THEN
             RAISE EXCEPTION 'intentional second-operation failure';
           END IF;
           INSERT INTO mirrored VALUES (row_id, row_name)
             ON CONFLICT (id) DO UPDATE SET name=EXCLUDED.name;
           INSERT INTO calls VALUES(op, row_id, row_name);
         END $$;
         CREATE PROCEDURE live_delete(row_id INTEGER, row_name TEXT)
         LANGUAGE plpgsql AS $$
         BEGIN
           DELETE FROM mirrored WHERE id=row_id;
           INSERT INTO calls VALUES('DELETE', row_id, row_name);
         END $$;",
        )
        .await?;
    Ok(())
}

async fn reaction(
    plugin: &PluginLibrary,
    database: &Database,
    path: &Path,
    graph: &str,
) -> Result<PluginDeliveryReactionProxy> {
    plugin.factories()[0]
        .create_delivery_reaction(
            component_id(101),
            reaction_settings(database),
            scope(graph),
            indexes(path)?,
            options(),
            reaction_inputs()?,
        )
        .await
}

async fn open(
    plugins: &Plugins,
    database: &Database,
    path: &Path,
) -> Result<(DrasiLib, Arc<QuerySourceProgress>, QueryResults)> {
    let progress = Arc::new(QuerySourceProgress::new(
        ComponentBatch::GRAPH_ID,
        component_id(46),
    )?);
    let query = query(path.join("query").as_path(), progress.clone())
        .await?
        .with_recovery_scope(INSTANCE)?
        .with_lane()?;
    let (provider, node, pairing) = paired_node(
        drasi_bootstrap_provider_postgres::POSTGRES_COORDINATED_KIND,
        &component_id(77),
    )?;
    let results = query.results();
    let reaction = reaction(
        &plugins.reaction,
        database,
        &path.join("subscriber"),
        ComponentBatch::GRAPH_ID,
    )
    .await?;
    let factory = plugins.source.factories()[0].clone();
    let resource = ResourceId::try_new("store")?;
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
                "coordinatedSnapshot".into(),
                ConfigurationValue::Literal(json!(true)),
            ),
        ])
        .into_iter()
        .chain(
            settings_fields(&coordinated_config(&database.config), &settings)
                .into_iter()
                .map(|(key, value)| (key.into(), value)),
        )
        .collect(),
        // The source's progress is its own port view, kept in a persistent
        // store.
        dependencies: BTreeMap::from([(
            drasi_source_postgres::PROGRESS_DEPENDENCY.into(),
            vec![resource.clone()],
        )]),
    };
    let batch = ComponentBatch::builder()
        .declare_resource(ResourceSpecification {
            id: resource.clone(),
            purpose: ResourcePurpose::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "store".into(),
        })?
        .provide_resource(
            resource,
            QueryStateStoreResource::handle(
                ResourcePurpose::StateStore,
                indexes(&path.join("source-progress"))?,
            ),
        )?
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
        .component(
            drasi_lib::graph::ComponentName::try_new("provider").expect("provider component name"),
            provider,
            node,
        )
        .connect(pairing, Box::new(BoundedPipeConfig { capacity: 8 }))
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
        for name in ["query", "source", "reaction"] {
            tokio::time::timeout(
                TIMEOUT,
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
            .context("cleanup after rejected PostgreSQL graph")?;
        return Err(error);
    }
    assert_eq!(
        core.graph_control()?.desired_snapshot().id.as_ref(),
        ComponentBatch::GRAPH_ID
    );
    Ok((core, progress, results))
}

pub(super) async fn count(database: &Database) -> Result<i64> {
    Ok(database
        .client()
        .query_one("SELECT count(*) FROM calls", &[])
        .await?
        .get(0))
}

async fn wait_mirrored(database: &Database, expected: &[(i32, &str)], calls: i64) -> Result<()> {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let rows = database
                .client()
                .query("SELECT id, name FROM mirrored ORDER BY id", &[])
                .await?;
            let actual = rows
                .iter()
                .map(|row| (row.get::<_, i32>(0), row.get::<_, String>(1)))
                .collect::<Vec<_>>();
            let expected = expected
                .iter()
                .map(|(id, name)| (*id, name.to_string()))
                .collect::<Vec<_>>();
            let count = count(database).await?;
            anyhow::ensure!(count <= calls, "stored procedure repeated an effect");
            if actual == expected && count == calls {
                return Result::<()>::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("PostgreSQL pipeline did not deliver expected rows")?
}

async fn end_to_end() -> Result<()> {
    for (dynamic, tls) in [(false, false), (true, false), (true, true)] {
        let plugins = plugins(dynamic)?;
        let database = if tls {
            tls::Certificates::new(false)?.database().await?
        } else {
            Database::new().await?
        };
        prepare_destination(&database).await?;
        let directory = tempfile::tempdir()?;
        let (core, progress, results) = open(&plugins, &database, directory.path()).await?;
        let slot = snapshot::managed_slot(&database).await?;
        database
            .client()
            .batch_execute(
                "BEGIN; INSERT INTO person VALUES(1, 'first');
             UPDATE person SET name='final' WHERE id=1;
             INSERT INTO person VALUES(2, 'temporary'); DELETE FROM person WHERE id=2; COMMIT;",
            )
            .await?;
        wait_mirrored(&database, &[(1, "final")], 1).await?;
        assert_eq!(results.snapshot()?.rows.len(), 1);
        database
            .wait_slot_feedback(&slot, committed(&progress))
            .await?;
        let position: Value = serde_json::from_slice(
            progress.snapshot().checkpoints[&SourceProgressKey::Source(component_id(77).clone())]
                .source_position
                .as_ref()
                .context("source cursor")?,
        )?;
        assert_eq!(position["managed_slot"], slot);
        if tls {
            let encrypted: bool = database.client().query_one(
                "SELECT bool_and(s.ssl) FROM pg_stat_ssl s JOIN pg_stat_activity a USING(pid)
                 WHERE a.backend_type='walsender' OR a.application_name='drasi-reaction-storedproc-postgres'",
                &[],
            ).await?.get(0);
            assert!(encrypted, "source and reaction must verify and use TLS");
        }
        let hostile = "007'); DROP TABLE person; --";
        database
            .client()
            .execute("UPDATE person SET name=$1 WHERE id=1", &[&hostile])
            .await?;
        wait_mirrored(&database, &[(1, hostile)], 2).await?;
        core.shutdown().await.result?;
        drop((core, results, progress));
        tls::retired(&database).await?;
        database
            .client()
            .batch_execute("INSERT INTO person VALUES(3, 'offline')")
            .await?;
        let (core, progress, results) = open(&plugins, &database, directory.path()).await?;
        assert_eq!(snapshot::managed_slot(&database).await?, slot);
        wait_mirrored(&database, &[(1, hostile), (3, "offline")], 3).await?;
        assert_eq!(results.snapshot()?.rows.len(), 2);
        database
            .wait_slot_feedback(&slot, committed(&progress))
            .await?;
        database
            .client()
            .batch_execute("DELETE FROM person WHERE id=1")
            .await?;
        wait_mirrored(&database, &[(3, "offline")], 4).await?;
        core.shutdown().await.result?;
        drop((core, results, progress));
        tls::retired(&database).await?;
        database.shutdown().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn libraries_share_one_instance_graph_and_recover_current_thread() -> Result<()> {
    end_to_end().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn libraries_share_one_instance_graph_and_recover_multithread() -> Result<()> {
    end_to_end().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn bootstrap_rejects_a_same_named_but_different_actual_owner() -> Result<()> {
    let plugins = plugins(true)?;
    let database = Database::new().await?;
    let expected = progress();
    let other = progress();
    let snapshot = paired_provider(
        &plugins.bootstrap.bootstrap_factories()[0],
        component_id(46),
        component_id(77).to_string(),
        &coordinated_config(&database.config),
        scope(expected.graph_id()),
        expected.clone(),
    )?;
    let path = tempfile::tempdir()?;
    let mut query = query(path.path(), other)
        .await?
        .with_recovery_scope(INSTANCE)?
        .with_bootstrap(snapshot);
    let failure = query
        .start(&lifecycle_ctx::start())
        .await
        .expect_err("different actual owner");
    assert!(
        // The query plugin refuses the provider when it is bound.
        format!("{failure:#}").contains("actual progress owner")
            || format!("{failure:#}").contains("actual processing owner"),
        "{failure:#}"
    );
    query.stop(&lifecycle_ctx::stop()).await?;
    assert!(expected.snapshot().checkpoints.is_empty());
    let slots: i64 = database
        .client()
        .query_one(
            "SELECT count(*) FROM pg_replication_slots WHERE slot_name LIKE 'drasi\\_%'",
            &[],
        )
        .await?
        .get(0);
    assert_eq!(slots, 0, "owner rejection must precede snapshot effects");
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn storedproc_resumes_partial_batches_and_deduplicates_destination_receipts() -> Result<()> {
    let plugins = plugins(true)?;
    let database = Database::new().await?;
    prepare_destination(&database).await?;
    database
        .client()
        .batch_execute("UPDATE failure_gate SET enabled=true")
        .await?;
    let directory = tempfile::tempdir()?;
    let owner = progress();
    let mut query = query(&directory.path().join("query"), owner.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut source = source(database.config.clone(), owner)?;
    source.start(&lifecycle_ctx::start()).await?;
    database
        .client()
        .batch_execute("INSERT INTO person VALUES(1, 'one'), (2, 'two')")
        .await?;
    let group = next(&mut source).await?;
    let outputs = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: group.envelope,
        })
        .await?;
    let ChangeOperation::Added { after, .. } = &outputs[0].envelope.changes().operations()[1]
    else {
        anyhow::bail!("expected two added query rows");
    };
    let row = QueryChangeCodec::decode_row(after)?;
    let failed_id = i32::try_from(
        QueryChangeCodec::row_values_to_json(&row.values)["id"]
            .as_i64()
            .context("second operation ID")?,
    )?;
    database
        .client()
        .execute("UPDATE failure_gate SET failed_id=$1", &[&failed_id])
        .await?;
    let input = || InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").unwrap(),
        envelope: outputs[0].envelope.clone(),
    };
    let path = directory.path().join("subscriber");
    let mut subscriber = reaction(&plugins.reaction, &database, &path, "plugin-postgres").await?;
    subscriber.initialize(&lifecycle_ctx::initialize()).await?;
    subscriber.start(&lifecycle_ctx::start()).await?;
    assert!(subscriber.handle(input()).await.is_err());
    assert_eq!(count(&database).await?, 1);
    assert_eq!(subscriber.progress().await?[0].completed_operations, 1);
    subscriber.stop(&lifecycle_ctx::stop()).await?;
    drop(subscriber);
    database
        .client()
        .batch_execute("UPDATE failure_gate SET enabled=false")
        .await?;
    let mut subscriber = reaction(&plugins.reaction, &database, &path, "plugin-postgres").await?;
    subscriber.initialize(&lifecycle_ctx::initialize()).await?;
    subscriber.start(&lifecycle_ctx::start()).await?;
    subscriber.handle(input()).await?;
    assert_eq!(count(&database).await?, 2);
    assert_eq!(subscriber.progress().await?[0].completed_operations, 2);
    subscriber.stop(&lifecycle_ctx::stop()).await?;
    drop(subscriber);

    // A fresh local receipt owner models recovery after a lost local response;
    // the existing destination receipt remains authoritative and is not deleted.
    let mut duplicate = reaction(
        &plugins.reaction,
        &database,
        &directory.path().join("unconfirmed-local-receipt"),
        "plugin-postgres",
    )
    .await?;
    duplicate.initialize(&lifecycle_ctx::initialize()).await?;
    duplicate.start(&lifecycle_ctx::start()).await?;
    duplicate.handle(input()).await?;
    assert_eq!(
        count(&database).await?,
        2,
        "committed destination effects must not repeat"
    );
    duplicate.stop(&lifecycle_ctx::stop()).await?;
    drop(duplicate);
    query.delivery_completed(&outputs).await?;
    source.stop(&lifecycle_ctx::stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}

pub(super) async fn captured(
    database: &Database,
    path: &Path,
    statement: &str,
) -> Result<(Query, Vec<OutputEnvelope>)> {
    let owner = progress();
    let mut query = query(path, owner.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut source = source(database.config.clone(), owner)?;
    source.start(&lifecycle_ctx::start()).await?;
    database.client().batch_execute(statement).await?;
    let group = next(&mut source).await?;
    let outputs = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: group.envelope,
        })
        .await?;
    source.stop(&lifecycle_ctx::stop()).await?;
    Ok((query, outputs))
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn storedproc_retries_only_rolled_back_retryable_sql_outcomes() -> Result<()> {
    let plugins = plugins(true)?;
    let database = Database::new().await?;
    prepare_destination(&database).await?;
    database
        .client()
        .batch_execute(
            "CREATE SEQUENCE retry_attempt;
         CREATE OR REPLACE PROCEDURE live_upsert(op TEXT, row_id INTEGER, row_name TEXT)
         LANGUAGE plpgsql AS $$
         BEGIN
           IF nextval('retry_attempt') <= 2 THEN
             RAISE EXCEPTION USING MESSAGE='injected serialization failure', ERRCODE='40001';
           END IF;
           INSERT INTO mirrored VALUES (row_id, row_name);
           INSERT INTO calls VALUES(op, row_id, row_name);
         END $$;",
        )
        .await?;
    let directory = tempfile::tempdir()?;
    let (mut query, outputs) = captured(
        &database,
        &directory.path().join("query"),
        "INSERT INTO person VALUES(1, 'retried')",
    )
    .await?;
    let mut subscriber = reaction(
        &plugins.reaction,
        &database,
        &directory.path().join("subscriber"),
        "plugin-postgres",
    )
    .await?;
    subscriber.initialize(&lifecycle_ctx::initialize()).await?;
    subscriber.start(&lifecycle_ctx::start()).await?;
    let input = || InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").expect("port"),
        envelope: outputs[0].envelope.clone(),
    };
    // One attempt per delivery: a rolled-back serialization failure is
    // returned as transient across the ABI and the graph retries the input.
    for _ in 0..2 {
        let error = subscriber.handle(input()).await.unwrap_err();
        assert!(
            matches!(
                drasi_lib::graph::delivery_failure_class(&error),
                Some(drasi_lib::graph::DeliveryFailureClass::Transient { .. })
            ),
            "{error:#}"
        );
        assert_eq!(count(&database).await?, 0);
    }
    subscriber.handle(input()).await?;
    assert_eq!(count(&database).await?, 1);
    let attempts: i64 = database
        .client()
        .query_one("SELECT last_value FROM retry_attempt", &[])
        .await?
        .get(0);
    assert_eq!(attempts, 3, "each retry is one attempt");
    assert_eq!(subscriber.progress().await?[0].completed_operations, 1);
    subscriber.stop(&lifecycle_ctx::stop()).await?;
    drop(subscriber);
    query.delivery_completed(&outputs).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn storedproc_cancellation_rolls_back_and_requires_joined_cleanup() -> Result<()> {
    let plugins = plugins(true)?;
    let database = Database::new().await?;
    prepare_destination(&database).await?;
    database
        .client()
        .batch_execute(
            "CREATE OR REPLACE PROCEDURE live_upsert(op TEXT, row_id INTEGER, row_name TEXT)
         LANGUAGE plpgsql AS $$
         BEGIN
           INSERT INTO mirrored VALUES (row_id, row_name);
           INSERT INTO calls VALUES(op, row_id, row_name);
           PERFORM pg_sleep(30);
         END $$;",
        )
        .await?;
    let directory = tempfile::tempdir()?;
    let (mut query, outputs) = captured(
        &database,
        &directory.path().join("query"),
        "INSERT INTO person VALUES(1, 'cancelled')",
    )
    .await?;
    let input = || InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").unwrap(),
        envelope: outputs[0].envelope.clone(),
    };
    let path = directory.path().join("subscriber");
    let mut settings = reaction_settings(&database);
    settings["commandTimeoutMs"] = json!(1000);
    let mut subscriber = plugins.reaction.factories()[0]
        .create_delivery_reaction(
            component_id(101),
            settings,
            scope("plugin-postgres"),
            indexes(&path)?,
            options(),
            reaction_inputs()?,
        )
        .await?;
    subscriber.initialize(&lifecycle_ctx::initialize()).await?;
    subscriber.start(&lifecycle_ctx::start()).await?;
    tokio::time::timeout(TIMEOUT, async {
        tokio::select! {
            result = subscriber.handle(input()) => anyhow::bail!("delivery completed before cancellation: {result:?}"),
            observed = async {
                loop {
                    let sleeping: bool = database.client().query_one(
                        "SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                         WHERE application_name='drasi-reaction-storedproc-postgres'
                         AND wait_event='PgSleep')", &[],
                    ).await?.get(0);
                    if sleeping { return Result::<()>::Ok(()); }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            } => observed,
        }
    }).await??;
    assert_eq!(
        count(&database).await?,
        0,
        "uncommitted writes must remain invisible"
    );
    assert_eq!(subscriber.progress().await?[0].completed_operations, 0);
    assert!(
        subscriber.start(&lifecycle_ctx::start()).await.is_err(),
        "cancellation must not authorize replacement"
    );
    subscriber.stop(&lifecycle_ctx::stop()).await?;
    drop(subscriber);
    tls::retired(&database).await?;
    assert_eq!(
        count(&database).await?,
        0,
        "cancelled effect must roll back before cleanup ends"
    );
    database
        .client()
        .batch_execute(
            "CREATE OR REPLACE PROCEDURE live_upsert(op TEXT, row_id INTEGER, row_name TEXT)
         LANGUAGE plpgsql AS $$
         BEGIN
           INSERT INTO mirrored VALUES (row_id, row_name);
           INSERT INTO calls VALUES(op, row_id, row_name);
         END $$;",
        )
        .await?;
    let mut subscriber = reaction(&plugins.reaction, &database, &path, "plugin-postgres").await?;
    subscriber.initialize(&lifecycle_ctx::initialize()).await?;
    subscriber.start(&lifecycle_ctx::start()).await?;
    subscriber.handle(input()).await?;
    assert_eq!(count(&database).await?, 1);
    subscriber.stop(&lifecycle_ctx::stop()).await?;
    drop(subscriber);
    query.delivery_completed(&outputs).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}

struct PausedBootstrap {
    inner: Arc<dyn SubscriberBootstrapProvider>,
    prepared: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    timestamps: Arc<std::sync::Mutex<Vec<u64>>>,
}

#[async_trait::async_trait]
impl SubscriberBootstrapProvider for PausedBootstrap {
    fn recovery_reader(&self) -> Option<SourceProgressReader> {
        self.inner.recovery_reader()
    }
    fn validate_subscriber_scope(
        &self,
        instance: &str,
        graph: &str,
        query: &ComponentId,
    ) -> Result<()> {
        self.inner.validate_subscriber_scope(instance, graph, query)
    }
    async fn prepare_with_state(&self, state: &dyn BootstrapState) -> Result<BootstrapPreparation> {
        self.inner.prepare_with_state(state).await
    }
    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        anyhow::bail!("coordinated state required")
    }
    async fn snapshot_with_state(&self, state: &dyn BootstrapState) -> Result<BootstrapSnapshot> {
        let snapshot = self.inner.snapshot_with_state(state).await?;
        self.prepared.notify_one();
        let release = self.release.clone();
        let timestamps = self.timestamps.clone();
        Ok(BootstrapSnapshot {
            watermarks: snapshot.watermarks,
            changes: Box::pin(
                futures::stream::once(async move {
                    release.notified().await;
                    snapshot.changes.map(move |envelope| {
                        let envelope = envelope?;
                        for change in GraphChangeCodec::decode_changes(&envelope)? {
                            timestamps
                                .lock()
                                .map_err(|_| anyhow::anyhow!("snapshot observations poisoned"))?
                                .push(change.transaction_time());
                        }
                        Result::<_>::Ok(envelope)
                    })
                })
                .flatten(),
            ),
        })
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.inner.complete_snapshot().await
    }
    fn completion_state(&self) -> Result<Option<bytes::Bytes>> {
        self.inner.completion_state()
    }
    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }
}

fn bootstrap(
    plugins: &Plugins,
    database: &Database,
    owner: Arc<QuerySourceProgress>,
) -> Result<Arc<dyn SubscriberBootstrapProvider>> {
    Ok(paired_provider(
        &plugins.bootstrap.bootstrap_factories()[0],
        component_id(46),
        component_id(77).to_string(),
        &coordinated_config(&database.config),
        scope(owner.graph_id()),
        owner,
    )?)
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn bootstrap_cancellation_preserves_intent_and_reset_replaces_only_its_unfinished_slot(
) -> Result<()> {
    let plugins = plugins(true)?;
    let database = Database::new().await?;
    database
        .client()
        .batch_execute("INSERT INTO person VALUES(1, 'initial')")
        .await?;
    let directory = tempfile::tempdir()?;
    let abandoned;
    {
        let owner = progress();
        let prepared = Arc::new(tokio::sync::Notify::new());
        let mut query = query(directory.path(), owner.clone())
            .await?
            .with_recovery_scope(INSTANCE)?
            .with_bootstrap(Arc::new(PausedBootstrap {
                inner: bootstrap(&plugins, &database, owner.clone())?,
                prepared: prepared.clone(),
                release: Arc::new(tokio::sync::Notify::new()),
                timestamps: Arc::default(),
            }));
        tokio::time::timeout(TIMEOUT, async {
            tokio::select! {
                result = query.start(lifecycle_ctx::held(lifecycle_ctx::start())) => anyhow::bail!("snapshot completed before cancellation: {result:?}"),
                _ = prepared.notified() => Result::<()>::Ok(()),
            }
        }).await??;
        assert!(owner.snapshot().checkpoints.is_empty());
        assert!(!owner.snapshot().bootstrap_complete);
        abandoned = snapshot::managed_slot(&database).await?;
        query.stop(&lifecycle_ctx::stop()).await?;
    }
    tls::retired(&database).await?;
    database
        .client()
        .batch_execute("UPDATE person SET name='after interruption'")
        .await?;
    {
        let owner = progress();
        let mut query = query(directory.path(), owner.clone())
            .await?
            .with_recovery_scope(INSTANCE)?
            .with_bootstrap(bootstrap(&plugins, &database, owner)?);
        let error = query
            .start(&lifecycle_ctx::start())
            .await
            .expect_err("strict recovery retains incomplete initialization");
        // The plugin query reports its refusal across the plugin boundary
        // as a message, not as a typed recovery error.
        assert!(
            format!("{error:#}").contains("bootstrap requires explicit recovery/reset"),
            "{error:#}"
        );
        query.stop(&lifecycle_ctx::stop()).await?;
        assert_eq!(snapshot::managed_slot(&database).await?, abandoned);
    }
    {
        let owner = progress();
        let mut query = query_with_recovery(
            directory.path(),
            owner.clone(),
            QueryRecoveryPolicy::AutoReset,
        )
        .await?
        .with_recovery_scope(INSTANCE)?
        .with_bootstrap(bootstrap(&plugins, &database, owner.clone())?);
        query.start(&lifecycle_ctx::start()).await?;
        assert_ne!(snapshot::managed_slot(&database).await?, abandoned);
        assert_eq!(
            rows(&query),
            vec![json!({"id":1,"name":"after interruption"})]
        );
        assert!(owner.snapshot().bootstrap_complete);
        query.stop(&lifecycle_ctx::stop()).await?;
    }
    let external: bool = database
        .client()
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM pg_replication_slots WHERE slot_name='live_slot')",
            &[],
        )
        .await?
        .get(0);
    assert!(external, "an externally managed slot must never be removed");
    database.shutdown().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn bootstrap_commits_exact_snapshot_before_concurrent_wal() -> Result<()> {
    let plugins = plugins(true)?;
    let database = Database::new().await?;
    database
        .client()
        .batch_execute("INSERT INTO person VALUES(1, 'before'), (2, 'deleted')")
        .await?;
    let directory = tempfile::tempdir()?;
    let owner = progress();
    let prepared = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let timestamps = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut query = query(directory.path(), owner.clone())
        .await?
        .with_recovery_scope(INSTANCE)?
        .with_bootstrap(Arc::new(PausedBootstrap {
            inner: bootstrap(&plugins, &database, owner.clone())?,
            prepared: prepared.clone(),
            release: release.clone(),
            timestamps: timestamps.clone(),
        }));
    let (started, written) = tokio::time::timeout(TIMEOUT, async {
        tokio::join!(
            query.start(lifecycle_ctx::held(lifecycle_ctx::start())),
            async {
                prepared.notified().await;
                database
                    .client()
                    .batch_execute(
                        "BEGIN; UPDATE person SET name='during' WHERE id=1;
                 DELETE FROM person WHERE id=2; INSERT INTO person VALUES(3,'live'); COMMIT;",
                    )
                    .await?;
                assert!(owner.snapshot().checkpoints.is_empty());
                release.notify_one();
                Result::<()>::Ok(())
            }
        )
    })
    .await?;
    started?;
    written?;
    assert_eq!(
        rows(&query),
        vec![
            json!({"id":1,"name":"before"}),
            json!({"id":2,"name":"deleted"})
        ]
    );
    let (mut source, _) = DirectSource::coordinated(
        component_id(77),
        StreamId::try_new("changes")?,
        coordinated_config(&database.config),
        owner,
    )?;
    source.start(&lifecycle_ctx::start()).await?;
    let group = next(&mut source).await?;
    let changes = SourceTransactionCodec::decode(&group.envelope, limits(16))?.into_changes();
    let latest_initial = *timestamps
        .lock()
        .unwrap()
        .iter()
        .max()
        .context("snapshot timestamps")?;
    let earliest_live = changes
        .iter()
        .map(|change| change.transaction_time())
        .min()
        .context("live transaction timestamp")?;
    assert!(
        earliest_live >= latest_initial,
        "snapshot timestamp {latest_initial} is ahead of its later WAL transaction {earliest_live}"
    );
    apply(&mut query, group).await?;
    assert_eq!(
        rows(&query),
        vec![
            json!({"id":1,"name":"during"}),
            json!({"id":3,"name":"live"})
        ]
    );
    source.stop(&lifecycle_ctx::stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.shutdown().await
}
