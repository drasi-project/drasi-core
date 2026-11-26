// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The standard SQLite source and file bootstrap plugins, linked statically,
//! behind ordinary hosted queries. Writes go through the source's
//! authenticated REST API.

use anyhow::{Context, Result};
use drasi_computation_plugin_sdk::{BootstrapSession, Scope, ServedSource};
use drasi_host_sdk::computation::NativePlugin;
use drasi_lib::{computation::v1::*, Query};
use futures::StreamExt;
use serde_json::{json, Value};
use std::{net::TcpListener, sync::Arc, time::Duration};

const REST_TOKEN: &str = "sqlite-host-rest-token";

/// Run one statement through the source's authenticated REST API.
async fn execute(port: u16, sql: &str) -> Result<()> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()?
        .post(format!("http://127.0.0.1:{port}/api/sql"))
        .bearer_auth(REST_TOKEN)
        .json(&json!({"execute": [{"sql": sql}]}))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

/// Supply the REST token as a secret reference, resolved from an in-memory
/// secret store bound to the batch.
fn bind_rest_token(
    builder: ComponentBatchBuilder,
    source: &mut ComponentSpecification,
) -> Result<ComponentBatchBuilder> {
    let resource = ResourceId::try_new("rest-token")?;
    source.configuration.insert(
        "authToken".into(),
        ConfigurationValue::Reference {
            resource: resource.clone(),
            key: "secret:rest-token".into(),
            secret: true,
        },
    );
    let secrets = drasi_lib::secret_store::MemorySecretStoreProvider::new()
        .with_secret("rest-token", REST_TOKEN);
    Ok(builder
        .declare_resource(ResourceSpecification {
            id: resource.clone(),
            role: ResourceRole::SecretStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "rest-token".into(),
        })?
        .provide_resource(
            resource,
            ResourceHandle::new(
                ResourceRole::SecretStore,
                Arc::new(ConfigurationResolverResource(Arc::new(
                    drasi_host_sdk::management::HostConfigurationResolver::new(Some(Arc::new(
                        secrets,
                    ))),
                ))),
            ),
        )?)
}

async fn snapshot_then_live(
    name: &str,
    seed: &str,
    keys: Value,
    mutation: &str,
    initial: Vec<Value>,
    updated: Value,
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    rusqlite::Connection::open(&path)?.execute_batch(seed)?;
    let mut factories = FactoryRegistry::standard();
    NativePlugin::from_definition(drasi_computation_source_sqlite::plugin()?)?
        .register_factories(&mut factories)?;
    let source_factory = factories
        .get_by_name(drasi_computation_source_sqlite::SQLITE_CHANGES, Some("1"))?
        .clone();
    let bootstrap_plugin =
        NativePlugin::from_definition(drasi_computation_bootstrap_sqlite::plugin()?)?;
    let file_bootstrap = bootstrap_plugin
        .bootstrap_factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref() == "drasi.sqlite/file-bootstrap"
        })
        .context("missing SQLite file bootstrap factory")?;
    let instance = format!("sqlite-file-{name}");
    let core = lib_integration_tests::query_builder()
        .with_component_factories(factories)
        .with_id(instance.clone())
        .build()
        .await?;
    let result = async {
        let source_id = ComponentId::try_new("112d9eea-2f2c-5bdd-b4cb-39779bace319")?;
        let stream = StreamId::try_new("source/out")?;
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let mut source = source_factory.specification_from_config(
            source_id.clone(),
            json!({
                "stream": stream, "path": path, "tables": ["items"], "tableKeys": keys,
                "maxTransactionChanges": 32, "maxTransactionBytes": 1 << 20,
                "maxTransactionDurationMs": 5000, "maxSqlBytes": 65536, "commandCapacity": 4,
                "outputCapacity": 2, "shutdownTimeoutMs": 5000,
                "pageSize": 32, "restApi": true, "restPort": port, "sqlApi": true,
            }),
        )?;
        let output = Endpoint::new(source_id.clone(), PortId::try_new("out")?);
        core.add_components(
            bind_rest_token(ComponentBatch::builder(), &mut source)?
                .component(
                    drasi_lib::computation::v1::ComponentName::try_new("fixture-source-1")
                        .expect("fixture component name"),
                    source,
                    source_factory,
                )
                .bind_stream(output.clone(), stream.clone())
                .build()?,
        )
        .await?;
        let graph_id = core.output_catalogue()?.graph_id().to_string();
        let mut pipeline = core.computation_pipeline()?.native_source(output)?;
        for query in ["primary", "observer"] {
            let query_name = ComponentName::try_new(query)?;
            let query_id = ComponentId::derive_owned(&source_id, &format!("query/{query}"))?;
            let bootstrap = file_bootstrap.create_provider(
                query_id.clone(),
                json!({
                    "path": path, "tables": ["items"], "tableKeys": keys,
                    "maxTables": 8, "maxBytes": 1 << 16, "maxDurationMs": 5000,
                    "outputCapacity": 1, "shutdownTimeoutMs": 5000,
                }),
                Some(Scope {
                    instance_id: instance.clone(),
                    graph_id: graph_id.clone(),
                    generation: 1,
                }),
                None,
                BootstrapSession::new(
                    Some(ServedSource {
                        source: source_id.clone(),
                        stream: stream.clone(),
                    }),
                    None,
                ),
            )?;
            let mut query_config = Query::cypher(query_name)
                .query("MATCH (n:items) RETURN n.id AS id,n.value AS value")
                .from_input_by_name(
                    drasi_core::ComponentName::try_new("source").expect("fixture component name"),
                )
                .enable_bootstrap(true)
                .build()?;
            query_config.inputs[0].component =
                drasi_lib::config::ComponentReference::by_id(source_id.clone());
            pipeline = pipeline
                .query_bootstrap(&query_id, bootstrap)?
                .query(query_config.with_assigned_id(query_id));
        }
        core.add_components(pipeline.build()?).await?;
        core.start().await?;
        let mut subscriptions = Vec::new();
        for query in ["primary", "observer"] {
            let query_name = ComponentName::try_new(query)?;
            let query_id = core.component_by_name(&query_name)?.id().clone();
            tokio::time::timeout(
                Duration::from_secs(5),
                core.component_by_id(&query_id)?.wait_started(),
            )
            .await??;
            let subscription = core.subscribe_query_results_by_name(&query_name).await?;
            assert_eq!(
                subscription.snapshot.to_vec(),
                initial,
                "{name}/{query} bootstrap"
            );
            subscriptions.push((query_name, subscription));
        }
        for (sql, expected) in [(mutation, vec![updated]), ("DELETE FROM items", Vec::new())] {
            execute(port, sql).await?;
            for (query_name, subscription) in &mut subscriptions {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let actual = core.get_query_results_by_name(query_name).await?;
                        if actual == expected {
                            return Ok::<_, anyhow::Error>(());
                        }
                        subscription
                            .stream
                            .next()
                            .await
                            .context("query reader closed")??;
                    }
                })
                .await
                .with_context(|| format!("{name}/{query_name} did not reach {expected:?}"))??;
            }
        }
        let source = core.component_by_name(
            &drasi_core::ComponentName::try_new("fixture-source-1")
                .expect("fixture component name"),
        )?;
        let source_generation = source.observed()?.generation;
        core.remove_query_by_name(
            &drasi_core::ComponentName::try_new("observer").expect("fixture component name"),
        )
        .await?;
        tokio::time::timeout(Duration::from_secs(5), source.wait_started()).await??;
        assert_eq!(source.observed()?.generation, source_generation);
        assert_eq!(
            core.component_by_name(
                &drasi_core::ComponentName::try_new("fixture-source-1")
                    .expect("fixture component name")
            )?
            .observed()?
            .lifecycle,
            ComponentLifecycle::Running
        );
        assert!(core
            .component_by_name(
                &drasi_core::ComponentName::try_new("primary").expect("fixture component name")
            )
            .is_ok());
        let journals: u64 = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE lower(substr(name,1,8))='__drasi_'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(
            journals, 0,
            "file bootstrap must not invent a journal or durable source boundary"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let cleanup = core.shutdown().await;
    result?;
    cleanup?;
    Ok(())
}

#[test]
fn file_bootstrap_and_live_sql_share_identity_in_hosted_queries() -> Result<()> {
    for threaded in [false, true] {
        let mut runtime = if threaded {
            tokio::runtime::Builder::new_multi_thread()
        } else {
            tokio::runtime::Builder::new_current_thread()
        };
        runtime.worker_threads(2).enable_all().build()?.block_on(async {
            for (name, schema, key, mutation, updated_id, empty) in [
                ("primary", "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT);INSERT INTO items VALUES(1,'before')",
                    None, "UPDATE items SET id=2,value='after'", 2, false),
                ("composite", "CREATE TABLE items(id INTEGER,a BLOB,b TEXT,value TEXT,PRIMARY KEY(a,b)) WITHOUT ROWID;INSERT INTO items VALUES(1,X'61','a:b|c','before')",
                    None, "UPDATE items SET a=X'62',value='after'", 1, false),
                ("custom", "CREATE TABLE items(id INTEGER PRIMARY KEY,code TEXT,value TEXT);INSERT INTO items VALUES(1,'original:key','before')",
                    Some("code"), "UPDATE items SET code='changed:key',value='after'", 1, false),
                ("rowid", "CREATE TABLE items(id INTEGER,rowid TEXT,_rowid_ TEXT,value TEXT);INSERT INTO items(oid,id,rowid,_rowid_,value) VALUES(7,1,'user-rowid','user-alias','before')",
                    None, "UPDATE items SET oid=9,value='after'", 1, false),
                ("shadowed", "CREATE TABLE items(id INTEGER,rowid TEXT,_rowid_ TEXT,oid TEXT,value TEXT);INSERT INTO items VALUES(1,'rowid','_rowid_','oid','before')",
                    Some("id"), "UPDATE items SET id=2,value='after'", 2, false),
                ("empty", "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)",
                    None, "INSERT INTO items VALUES(1,'after')", 1, true),
            ] {
                let keys = json!(key.map(|key| json!({"table": "items", "keyColumns": [key]}))
                    .into_iter().collect::<Vec<_>>());
                let initial = if empty { Vec::new() } else { vec![json!({"id":1,"value":"before"})] };
                snapshot_then_live(name, schema, keys, mutation, initial, json!({"id":updated_id,"value":"after"})).await?;
            }
            Ok::<_, anyhow::Error>(())
        })?;
    }
    Ok(())
}
