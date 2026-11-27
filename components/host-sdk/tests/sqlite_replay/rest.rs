// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The plugin's REST table routes against the source's own connection.

use super::*;
use drasi_core::models::SourceChange;
use reqwest::{Client, StatusCode};

/// A volatile `kind` source on `path/source.db` with unauthenticated REST
/// table routes on `port`.
fn volatile(path: &Path, port: u16) -> Value {
    json!({
        "stream": "changes", "path": path.join("source.db"), "tables": [],
        "maxTransactionChanges": 64, "maxTransactionBytes": 1 << 20,
        "maxTransactionDurationMs": 5000, "maxSqlBytes": 65536,
        "commandCapacity": 4, "outputCapacity": 16, "shutdownTimeoutMs": 5000,
        "pageSize": 64, "restApi": true, "restPort": port,
    })
}
async fn create(kind: &str, configuration: Value) -> Result<NativeComponentProxy> {
    let mut source = factory(kind)?.create_component(id(SOURCE_ID), configuration)?;
    source.initialize(&hooks::initialize_ctx()).await?;
    Ok(source)
}
fn changes(output: OutputEnvelope, kind: &str) -> Result<Vec<SourceChange>> {
    Ok(if kind == drasi_computation_source_sqlite::SQLITE_CHANGES {
        GraphChangeCodec::decode_changes(&output.envelope)?
    } else {
        SourceTransactionCodec::decode(&output.envelope, limits())?.into_changes()
    })
}
fn client() -> Result<Client> {
    Ok(Client::builder().no_proxy().timeout(DEADLINE).build()?)
}

#[tokio::test(flavor = "current_thread")]
async fn rest_crud_batches_and_rowids_use_the_source_connection() -> Result<()> {
    for kind in [
        drasi_computation_source_sqlite::SQLITE_CHANGES,
        drasi_computation_source_sqlite::SQLITE_TRANSACTIONS,
    ] {
        let directory = tempfile::tempdir()?;
        rusqlite::Connection::open(directory.path().join("source.db"))?.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT);
             CREATE TABLE keyless(rowid TEXT,value TEXT);",
        )?;
        let port = free_port()?;
        let mut source = create(kind, volatile(directory.path(), port)).await?;
        source.start(&hooks::start_ctx()).await?;
        let result = async {
            let base = format!("http://127.0.0.1:{port}");
            let client = client()?;
            assert_eq!(
                client.get(format!("{base}/health")).send().await?.status(),
                StatusCode::OK
            );
            assert_eq!(
                client
                    .get(format!("{base}/api/tables"))
                    .send()
                    .await?
                    .json::<Value>()
                    .await?,
                json!(["items", "keyless"]),
            );
            assert_eq!(
                client
                    .post(format!("{base}/api/tables/items"))
                    .json(&json!({"id":1,"value":"first"}))
                    .send()
                    .await?
                    .status(),
                StatusCode::OK
            );
            let first = changes(next(&mut source).await?, kind)?;
            assert!(matches!(&first[..], [SourceChange::Insert { .. }]));
            let identity = first[0].get_reference().clone();
            assert_eq!(
                client
                    .get(format!("{base}/api/tables/items/1"))
                    .send()
                    .await?
                    .json::<Value>()
                    .await?,
                json!({"id":1,"value":"first"})
            );
            assert_eq!(
                client
                    .put(format!("{base}/api/tables/items/1"))
                    .json(&json!({"value":"updated"}))
                    .send()
                    .await?
                    .status(),
                StatusCode::OK
            );
            assert!(matches!(&changes(next(&mut source).await?, kind)?[..],
                [SourceChange::Update { element, .. }] if element.get_reference() == &identity));
            assert_eq!(
                client
                    .delete(format!("{base}/api/tables/items/1"))
                    .send()
                    .await?
                    .status(),
                StatusCode::OK
            );
            assert!(matches!(&changes(next(&mut source).await?, kind)?[..],
                [SourceChange::Delete { metadata }] if metadata.reference == identity));
            assert_eq!(
                client
                    .get(format!("{base}/api/tables/items/1"))
                    .send()
                    .await?
                    .status(),
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                client
                    .post(format!("{base}/api/batch"))
                    .json(&json!({"operations":[
                        {"op":"insert","table":"items","data":{"id":2,"value":"initial"}},
                        {"op":"update","table":"items","id":"2","data":{"value":"final"}}
                    ]}))
                    .send()
                    .await?
                    .status(),
                StatusCode::OK
            );
            assert_eq!(changes(next(&mut source).await?, kind)?.len(), 2);
            assert_eq!(
                client
                    .post(format!("{base}/api/batch"))
                    .json(&json!({"operations":[
                        {"op":"insert","table":"items","data":{"id":3,"value":"rollback"}},
                        {"op":"insert","table":"items","data":{"id":2,"value":"duplicate"}}
                    ]}))
                    .send()
                    .await?
                    .status(),
                StatusCode::INTERNAL_SERVER_ERROR
            );
            assert_eq!(
                client
                    .get(format!("{base}/api/tables/items"))
                    .send()
                    .await?
                    .json::<Value>()
                    .await?,
                json!([{"id":2,"value":"final"}])
            );
            assert!(
                timeout(Duration::from_millis(20), source.next())
                    .await
                    .is_err(),
                "failed REST batch cannot publish a prefix"
            );
            assert_eq!(
                client
                    .post(format!("{base}/api/tables/keyless"))
                    .json(&json!({"rowid":"user-column","value":"keyless"}))
                    .send()
                    .await?
                    .status(),
                StatusCode::OK
            );
            assert!(changes(next(&mut source).await?, kind)?[0]
                .get_reference()
                .element_id
                .starts_with("sqlite:rowid:v1:"));
            assert_eq!(
                client
                    .get(format!("{base}/api/tables/keyless/1"))
                    .send()
                    .await?
                    .json::<Value>()
                    .await?,
                json!({"rowid":"user-column","value":"keyless"})
            );
            assert_eq!(
                client
                    .get(format!("{base}/api/tables/__drasi_native_state_v1"))
                    .send()
                    .await?
                    .status(),
                StatusCode::BAD_REQUEST
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = source.stop(&hooks::stop_ctx()).await;
        result.context(kind)?;
        cleanup?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn rest_honors_configured_keys_and_table_filters() -> Result<()> {
    let directory = tempfile::tempdir()?;
    rusqlite::Connection::open(directory.path().join("source.db"))?.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,code TEXT,value TEXT);
         CREATE TABLE hidden(id INTEGER PRIMARY KEY);",
    )?;
    let port = free_port()?;
    let mut settings = volatile(directory.path(), port);
    settings["tables"] = json!(["items"]);
    settings["tableKeys"] = json!([{"table": "items", "keyColumns": ["code"]}]);
    let mut source = create(drasi_computation_source_sqlite::SQLITE_CHANGES, settings).await?;
    source.start(&hooks::start_ctx()).await?;
    let result = async {
        let base = format!("http://127.0.0.1:{port}");
        let client = client()?;
        assert_eq!(
            client
                .get(format!("{base}/api/tables"))
                .send()
                .await?
                .json::<Value>()
                .await?,
            json!(["items"])
        );
        assert_eq!(
            client
                .get(format!("{base}/api/tables/hidden"))
                .send()
                .await?
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            client
                .post(format!("{base}/api/tables/items"))
                .json(&json!({
                    "id":1, "code":"natural-key", "value":"before"
                }))
                .send()
                .await?
                .status(),
            StatusCode::OK
        );
        next(&mut source).await?;
        assert_eq!(
            client
                .get(format!("{base}/api/tables/items/1"))
                .send()
                .await?
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            client
                .put(format!("{base}/api/tables/items/natural-key"))
                .json(&json!({"code":"new-key","value":"after"}))
                .send()
                .await?
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            GraphChangeCodec::decode_changes(&next(&mut source).await?.envelope)?.len(),
            2
        );
        assert_eq!(
            client
                .get(format!("{base}/api/tables/items/new-key"))
                .send()
                .await?
                .json::<Value>()
                .await?,
            json!({"id":1,"code":"new-key","value":"after"})
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let cleanup = source.stop(&hooks::stop_ctx()).await;
    result?;
    cleanup
}

#[tokio::test(flavor = "current_thread")]
async fn rest_writes_feed_the_actual_persistent_query_and_hide_journals() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = free_port()?;
    let owner = progress();
    let mut consumer = query(directory.path(), owner.clone()).await?;
    consumer.start(&hooks::start_ctx()).await?;
    let mut producer = source(config(directory.path(), Some(port)), owner).await?;
    producer.start(&hooks::start_ctx()).await?;
    execute(
        port,
        &["CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)"],
    )
    .await?;
    let base = format!("http://127.0.0.1:{port}");
    let client = client()?;
    assert_eq!(
        client
            .get(format!("{base}/api/tables"))
            .bearer_auth(TOKEN)
            .send()
            .await?
            .json::<Value>()
            .await?,
        json!(["items"])
    );
    assert_eq!(
        client
            .post(format!("{base}/api/tables/items"))
            .bearer_auth(TOKEN)
            .json(&json!({"id":1,"value":"durable"}))
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    apply(&mut consumer, next(&mut producer).await?).await?;
    assert_eq!(rows(&consumer).await, [json!({"id":1,"value":"durable"})]);
    producer.stop(&hooks::stop_ctx()).await?;
    consumer.stop(&hooks::stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn rest_bind_failure_does_not_create_or_admit_sql_work() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let occupied = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = occupied.local_addr()?.port();
    let path = directory.path().join("source.db");
    let mut source = create(
        drasi_computation_source_sqlite::SQLITE_CHANGES,
        volatile(directory.path(), port),
    )
    .await?;
    assert!(source.start(&hooks::start_ctx()).await.is_err());
    assert!(!path.exists());
    assert!(source.start(&hooks::start_ctx()).await.is_err());
    assert!(!path.exists());
    source.stop(&hooks::stop_ctx()).await?;
    drop(occupied);
    source.start(&hooks::start_ctx()).await?;
    assert!(path.exists());
    assert_eq!(
        client()?
            .get(format!("http://127.0.0.1:{port}/health"))
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    source.stop(&hooks::stop_ctx()).await?;
    Ok(())
}
