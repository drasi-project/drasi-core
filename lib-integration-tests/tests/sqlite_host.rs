// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The standard SQLite source and file bootstrap plugins, linked statically,
//! behind ordinary hosted queries. Writes go through the source's
//! authenticated REST API.

use anyhow::{Context, Result};
use drasi_host_sdk::management::{
    linked_middleware_registry, ApplicationProvider, HostConfigurationResolver,
    HostManagementResources,
};
use drasi_host_sdk::plugins::PluginLibrary;
use drasi_lib::graph::*;
use serde_json::{json, Value};
use std::{net::TcpListener, sync::Arc, time::Duration};

const REST_TOKEN: &str = "sqlite-host-rest-token";

/// Run one statement through the source's authenticated REST API.
async fn execute(port: u16, sql: &str) -> Result<()> {
    drasi_http_common::client::builder()?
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
    // The host installs the SQLite source, the SQLite snapshot bootstrap
    // provider and the query plugin, and supplies the secret store that
    // holds the source's REST token.
    let mut plugins = drasi_host_sdk::PluginRegistry::new();
    for plugin in [
        drasi_source_sqlite::plugin()?,
        drasi_bootstrap_provider_sqlite::plugin()?,
        drasi_continuous_model_query::plugin()?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }
    let resources = HostManagementResources::new(&plugins, linked_middleware_registry())?
        .with_application_provider(
            "secrets",
            ApplicationProvider::SecretStore(Arc::new(
                HostConfigurationResolver::new().with_secret("rest-token", REST_TOKEN),
            )),
        )?;
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let query = json!({
        "kind": "drasi.continuous-model/query",
        "inputs": ["source"],
        "config": {"query": "MATCH (n:items) RETURN n.id AS id,n.value AS value"},
    });
    let definition = json!({
        "version": 1,
        "secretStores": {"secrets": {"kind": "drasi.secret-store/application"}},
        "sources": {"source": {
            "kind": drasi_source_sqlite::SQLITE_CHANGES_KIND,
            "bootstrap": {"provider": "snapshot"},
            "config": {
                "path": path, "tables": ["items"], "tableKeys": keys,
                "maxTransactionChanges": 32, "maxTransactionBytes": 1 << 20,
                "maxTransactionDurationMs": 5000, "maxSqlBytes": 65536, "commandCapacity": 4,
                "outputCapacity": 2, "shutdownTimeoutMs": 5000,
                "pageSize": 32, "restApi": true, "restPort": port, "sqlApi": true,
                "authToken": "${secret:rest-token}",
            },
        }},
        "bootstrapProviders": {"snapshot": {
            "kind": drasi_bootstrap_provider_sqlite::SQLITE_SNAPSHOT_KIND,
            "config": {
                "path": path, "tables": ["items"], "tableKeys": keys,
                "maxTables": 8, "maxBytes": 1 << 16, "maxDurationMs": 5000,
                "outputCapacity": 1, "shutdownTimeoutMs": 5000,
            },
        }},
        "continuousModels": {"primary": query, "observer": query},
    });
    let core = drasi_lib::DrasiLib::builder()
        .with_id(format!("sqlite-file-{name}"))
        .with_plugins(&plugins)
        .with_management_resources(Arc::new(resources))
        .with_definition(serde_json::from_value(definition)?)
        .build()
        .await?;
    let result = async {
        core.start().await?;
        let mut queries = Vec::new();
        for query in ["primary", "observer"] {
            let query_name = ComponentName::try_new(query)?;
            let query_id = core
                .graph_control()?
                .component_handle_by_name(&query_name)?
                .id()
                .clone();
            tokio::time::timeout(
                Duration::from_secs(5),
                core.graph_control()?
                    .component_handle_by_id(&query_id)?
                    .wait_started(),
            )
            .await??;
            assert_eq!(
                lib_integration_tests::query_rows(&core, query).await?,
                initial,
                "{name}/{query} bootstrap"
            );
            queries.push(query);
        }
        for (sql, expected) in [(mutation, vec![updated]), ("DELETE FROM items", Vec::new())] {
            execute(port, sql).await?;
            for query in &queries {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        if lib_integration_tests::query_rows(&core, query).await? == expected {
                            return Ok::<_, anyhow::Error>(());
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .with_context(|| format!("{name}/{query} did not reach {expected:?}"))??;
            }
        }
        let source = core.graph_control()?.component_handle_by_name(
            &drasi_core::ComponentName::try_new("source").expect("fixture component name"),
        )?;
        let source_generation = source.observed()?.generation;
        let removed = core.remove_component("observer").await?;
        core.settled(removed.revision()).await?;
        // The retained source can still be finishing its reactivation after
        // the removal returns; it keeps its generation and runs again.
        tokio::time::timeout(Duration::from_secs(5), async {
            while source.observed()?.lifecycle != ComponentLifecycle::Running {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        assert_eq!(source.observed()?.generation, source_generation);
        assert!(core
            .graph_control()?
            .component_handle_by_name(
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
    let cleanup = core.shutdown().await.result;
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
