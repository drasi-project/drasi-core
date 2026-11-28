// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The standard SQLite source plugin's replay journal through the Host SDK:
//! the `drasi.sqlite/replay-transactions` factory bound to an actual query's
//! `source_progress`, written through its authenticated REST API, and read
//! directly with `next()` into a real continuous query plugin instance.

use anyhow::{Context, Result};
use drasi_core::computation::ComputationIndexProvider;
use drasi_host_sdk::computation::{
    PluginComponentFactory, PluginComponentProxy, PluginLibrary, PluginServices,
};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::computation::v1::*;
use drasi_plugin_sdk::Scope;
use serde_json::{json, Value};
use std::{
    num::{NonZeroU64, NonZeroUsize},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::time::timeout;

#[path = "common/hooks.rs"]
mod hooks;
#[path = "sqlite_replay/progress.rs"]
mod progress;
#[path = "sqlite_replay/rest.rs"]
mod rest;

const GRAPH: &str = "sqlite-replay";
const SOURCE_ID: &str = "00000000-0000-0000-0000-00000000004d";
const QUERY_ID: &str = "00000000-0000-0000-0000-00000000002e";
const TOKEN: &str = "sqlite-replay-rest-token";
const DEADLINE: Duration = Duration::from_secs(10);

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("positive test bound")
}
fn id(value: &str) -> ComponentId {
    ComponentId::try_new(value).expect("test component ID")
}
fn stream(value: &str) -> StreamId {
    StreamId::try_new(value).expect("test stream ID")
}
fn limits() -> SourceTransactionLimits {
    SourceTransactionLimits {
        max_changes: size(64),
        max_bytes: size(1 << 20),
        max_duration_ms: NonZeroU64::new(5000).expect("transaction deadline"),
    }
}
fn free_port() -> Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// The statically linked standard SQLite source factory of `kind`.
fn factory(kind: &str) -> Result<Arc<PluginComponentFactory>> {
    PluginLibrary::from_definition(drasi_source_sqlite::plugin()?)?
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == kind)
        .cloned()
        .with_context(|| format!("missing SQLite factory {kind}"))
}
fn scope() -> Scope {
    Scope {
        instance_id: GRAPH.into(),
        graph_id: GRAPH.into(),
        generation: 1,
    }
}

/// The flat replay configuration on `path/source.db`, with the authenticated
/// REST and SQL API on `rest_port`.
fn config(path: &Path, rest_port: Option<u16>) -> Value {
    let mut configuration = json!({
        "stream": "changes", "path": path.join("source.db"), "tables": [],
        "maxJournalTransactions": 8, "maxJournalBytes": 8 << 20,
        "maxTransactionChanges": 64, "maxTransactionBytes": 1 << 20,
        "maxTransactionDurationMs": 5000, "maxSqlBytes": 65536,
        "commandCapacity": 4, "outputCapacity": 2, "shutdownTimeoutMs": 5000,
        "pageSize": 64,
    });
    if let Some(port) = rest_port {
        configuration["restApi"] = true.into();
        configuration["restPort"] = port.into();
        configuration["authToken"] = TOKEN.into();
        configuration["sqlApi"] = true.into();
    }
    configuration
}
fn progress() -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new(GRAPH, id(QUERY_ID)).expect("query progress"))
}
/// The statically linked continuous query plugin's indexed query factory.
fn query_factory() -> Result<Arc<PluginComponentFactory>> {
    PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == "drasi.query/indexed")
        .cloned()
        .context("indexed query factory")
}
/// An initialized plugin query whose committed input progress is `progress`.
async fn query(path: &Path, progress: Arc<QuerySourceProgress>) -> Result<PluginComponentProxy> {
    let provider: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
        path.join("query"),
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
        ),
    ));
    let limits = limits();
    let mut query = query_factory()?.create_component_with_processing_owner(
        id(QUERY_ID),
        json!({
            "query": "MATCH (n:items) RETURN n.id AS id, n.value AS value",
            "stream": "results", "outboxCapacity": 8, "recovery": "strict",
            "sourceTransactions": {
                "maxChanges": limits.max_changes, "maxBytes": limits.max_bytes,
                "maxDurationMs": limits.max_duration_ms,
            },
        }),
        scope(),
        provider,
        Some(progress),
    )?;
    query.initialize(&hooks::initialize_ctx()).await?;
    Ok(query)
}
/// An initialized replay source bound to the query's actual progress.
async fn source(
    configuration: Value,
    progress: Arc<QuerySourceProgress>,
) -> Result<PluginComponentProxy> {
    let mut source = factory(drasi_source_sqlite::SQLITE_REPLAY)?.create_component_with_services(
        id(SOURCE_ID),
        configuration,
        scope(),
        PluginServices {
            source_progress: Some(progress),
            ..Default::default()
        },
    )?;
    source.initialize(&hooks::initialize_ctx()).await?;
    Ok(source)
}
async fn next(source: &mut PluginComponentProxy) -> Result<OutputEnvelope> {
    timeout(DEADLINE, source.next())
        .await??
        .context("source ended")
}
async fn apply(
    query: &mut PluginComponentProxy,
    output: OutputEnvelope,
) -> Result<Vec<OutputEnvelope>> {
    let result = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: output.envelope,
        })
        .await?;
    query.delivery_completed(&result).await?;
    Ok(result)
}
async fn rows(query: &PluginComponentProxy) -> Vec<Value> {
    let snapshot = query
        .output_readers()
        .ports()
        .get(&PortId::try_new("out").expect("query output port"))
        .and_then(|readers| readers.snapshot())
        .cloned()
        .expect("query result snapshot reader")
        .snapshot()
        .await
        .expect("query result snapshot");
    let mut rows: Vec<_> = snapshot
        .records()
        .values()
        .map(|row| {
            QueryChangeCodec::row_values_to_json(
                &QueryChangeCodec::decode_row(row)
                    .expect("query result row")
                    .values,
            )
        })
        .collect();
    rows.sort_by_key(|row| row.to_string());
    rows
}
fn journal_state(path: &Path) -> Result<(u64, u64, u64)> {
    Ok(
        rusqlite::Connection::open(path.join("source.db"))?.query_row(
            "SELECT head,retired,bytes FROM __drasi_journal_state_v1 WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?,
    )
}

/// One authenticated `/api/sql` request: its status and JSON (or text) body.
async fn sql(port: u16, request: Value) -> Result<(reqwest::StatusCode, Value)> {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(DEADLINE)
        .build()?
        .post(format!("http://127.0.0.1:{port}/api/sql"))
        .bearer_auth(TOKEN)
        .json(&request)
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await?;
    Ok((
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    ))
}
fn statements(statements: &[&str]) -> Value {
    json!({"execute": statements.iter().map(|sql| json!({"sql": sql})).collect::<Vec<_>>()})
}
/// Run `statements` in one transaction through the source's connection.
async fn execute(port: u16, sql_statements: &[&str]) -> Result<()> {
    let (status, body) = sql(port, statements(sql_statements)).await?;
    anyhow::ensure!(
        status.is_success(),
        "{sql_statements:?} failed: {status} {body}"
    );
    Ok(())
}
/// Run `statements` in one transaction that must be refused; the message.
async fn refused(port: u16, sql_statements: &[&str]) -> Result<String> {
    let (status, body) = sql(port, statements(sql_statements)).await?;
    anyhow::ensure!(
        !status.is_success(),
        "{sql_statements:?} was committed: {body}"
    );
    Ok(body.to_string())
}
/// One read through the source's connection.
async fn read(port: u16, statement: &str) -> Result<Vec<Value>> {
    let (status, body) = sql(port, json!({"query": {"sql": statement}})).await?;
    anyhow::ensure!(status.is_success(), "{statement} failed: {status} {body}");
    body["rows"]
        .as_array()
        .cloned()
        .with_context(|| format!("{statement} returned no rows: {body}"))
}

#[tokio::test(flavor = "current_thread")]
async fn journal_capacity_and_failed_commit_roll_back_both_sql_and_replay_records() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = free_port()?;
    let progress = progress();
    let mut query = query(directory.path(), progress.clone()).await?;
    query.start(&hooks::start_ctx()).await?;
    let mut settings = config(directory.path(), Some(port));
    settings["maxJournalTransactions"] = 1.into();
    let mut source = source(settings, progress).await?;
    source.start(&hooks::start_ctx()).await?;
    execute(
        port,
        &[
            "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)",
            "CREATE TABLE child(id INTEGER PRIMARY KEY,parent INTEGER REFERENCES items(id) DEFERRABLE INITIALLY DEFERRED)",
        ],
    )
    .await?;
    refused(port, &["INSERT INTO child VALUES(1,999)"]).await?;
    assert!(read(port, "SELECT * FROM child").await?.is_empty());
    execute(port, &["INSERT INTO items VALUES(1,'first')"]).await?;
    let error = refused(port, &["INSERT INTO items VALUES(2,'second')"]).await?;
    assert!(error.contains("journal is full"), "{error}");
    assert_eq!(read(port, "SELECT * FROM items").await?.len(), 1);
    apply(&mut query, next(&mut source).await?).await?;
    read(port, "SELECT 1").await?;
    execute(port, &["INSERT INTO items VALUES(2,'second')"]).await?;
    apply(&mut query, next(&mut source).await?).await?;
    read(port, "SELECT 1").await?;
    source.stop(&hooks::stop_ctx()).await?;
    assert_eq!(journal_state(directory.path())?, (2, 2, 0));
    assert_eq!(rows(&query).await.len(), 2);
    query.stop(&hooks::stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn application_sql_cannot_shadow_or_attach_side_effects_to_the_replay_journal() -> Result<()>
{
    let directory = tempfile::tempdir()?;
    let port = free_port()?;
    let progress = progress();
    let mut query = query(directory.path(), progress.clone()).await?;
    query.start(&hooks::start_ctx()).await?;
    let mut source = source(config(directory.path(), Some(port)), progress).await?;
    source.start(&hooks::start_ctx()).await?;
    execute(
        port,
        &["CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)"],
    )
    .await?;
    for statement in [
        "CREATE TEMP TABLE __drasi_journal_outbox_v1(sequence INTEGER PRIMARY KEY,timestamp INTEGER,payload BLOB)",
        "CREATE TRIGGER unwanted AFTER INSERT ON __drasi_journal_outbox_v1 BEGIN INSERT INTO items VALUES(99,'unrecorded'); END",
        "CREATE INDEX unwanted_index ON __drasi_journal_outbox_v1(timestamp)",
        "CREATE VIEW __drasi_alias AS SELECT 1",
        "CREATE TABLE unwanted(id INTEGER PRIMARY KEY,parent INTEGER REFERENCES __drasi_journal_state_v1(singleton))",
        "UPDATE __drasi_journal_state_v1 SET retired=head",
    ] {
        refused(port, &["INSERT INTO items VALUES(1,'rollback')", statement])
            .await
            .context(statement)?;
        assert!(read(port, "SELECT * FROM items").await?.is_empty(), "{statement}");
    }
    let (status, body) = sql(
        port,
        json!({"query": {"sql": "SELECT * FROM __drasi_journal_outbox_v1"}}),
    )
    .await?;
    assert!(!status.is_success(), "{body}");
    execute(port, &["INSERT INTO items VALUES(2,'valid')"]).await?;
    apply(&mut query, next(&mut source).await?).await?;
    read(port, "SELECT 1").await?;
    source.stop(&hooks::stop_ctx()).await?;
    assert_eq!(journal_state(directory.path())?, (1, 1, 0));
    assert_eq!(rows(&query).await, [json!({"id":2,"value":"valid"})]);
    query.stop(&hooks::stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn replay_requires_real_file_storage_and_never_adopts_existing_data() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let progress = progress();
    let mut query = query(directory.path(), progress.clone()).await?;
    query.start(&hooks::start_ctx()).await?;
    for alias in [":memory:", "file::memory:?cache=shared"] {
        let mut settings = config(directory.path(), None);
        settings["path"] = alias.into();
        let mut source = source(settings, progress.clone()).await?;
        let error = source
            .start(&hooks::start_ctx())
            .await
            .expect_err("in-memory replay");
        assert!(
            format!("{error:#}").contains("persistent database file"),
            "{alias}: {error:#}"
        );
        source.stop(&hooks::stop_ctx()).await?;
    }
    rusqlite::Connection::open(directory.path().join("source.db"))?.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT); INSERT INTO items VALUES(1,'existing');",
    )?;
    let mut source = source(config(directory.path(), None), progress).await?;
    let error = source
        .start(&hooks::start_ctx())
        .await
        .expect_err("existing rows without a coordinated snapshot");
    assert!(
        format!("{error:#}").contains("coordinated bootstrap"),
        "{error:#}"
    );
    source.stop(&hooks::stop_ctx()).await?;
    let connection = rusqlite::Connection::open(directory.path().join("source.db"))?;
    assert_eq!(
        connection.query_row("SELECT count(*) FROM items", [], |row| row
            .get::<_, usize>(0))?,
        1
    );
    assert_eq!(
        connection.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='__drasi_journal_state_v1'",
            [],
            |row| row.get::<_, usize>(0)
        )?,
        0
    );
    query.stop(&hooks::stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn durable_start_refuses_rebinding_missing_history_and_key_changes() -> Result<()> {
    for fault in ["binding", "keys", "missing", "external keys", "disable"] {
        let directory = tempfile::tempdir()?;
        let port = free_port()?;
        let progress = progress();
        let mut query = query(directory.path(), progress.clone()).await?;
        query.start(&hooks::start_ctx()).await?;
        let mut first = source(config(directory.path(), Some(port)), progress.clone()).await?;
        first.start(&hooks::start_ctx()).await?;
        execute(
            port,
            &["CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)"],
        )
        .await?;
        execute(port, &["INSERT INTO items VALUES(1,'first')"]).await?;
        first.stop(&hooks::stop_ctx()).await?;
        drop(first);
        let connection = rusqlite::Connection::open(directory.path().join("source.db"))?;
        match fault {
            "missing" => {
                connection.execute("DELETE FROM __drasi_journal_outbox_v1", [])?;
            }
            "external keys" => {
                // The table is rebuilt keyed by `value`: its element IDs change.
                connection.execute_batch(
                    "CREATE TABLE rebuilt(id INTEGER, value TEXT PRIMARY KEY);
                     INSERT INTO rebuilt SELECT id, value FROM items;
                     DROP TABLE items; ALTER TABLE rebuilt RENAME TO items;",
                )?;
            }
            _ => {}
        }
        drop(connection);
        let mut settings = config(directory.path(), None);
        let mut second = match fault {
            "disable" => {
                for journal in ["maxJournalTransactions", "maxJournalBytes"] {
                    settings
                        .as_object_mut()
                        .context("configuration object")?
                        .remove(journal);
                }
                let mut second = factory(drasi_source_sqlite::SQLITE_TRANSACTIONS)?
                    .create_component(id(SOURCE_ID), settings)?;
                second.initialize(&hooks::initialize_ctx()).await?;
                second
            }
            "binding" => {
                settings["tables"] = json!(["items"]);
                source(settings, progress).await?
            }
            "keys" => {
                settings["tableKeys"] = json!([{"table": "items", "keyColumns": ["value"]}]);
                source(settings, progress).await?
            }
            _ => source(settings, progress).await?,
        };
        let error = second.start(&hooks::start_ctx()).await.expect_err(fault);
        let expected = match fault {
            "binding" | "keys" => "journal belongs to a different source",
            "missing" => "journal has missing or damaged records",
            "external keys" => "identity columns of captured table 'items'",
            _ => "cannot disable replay on a journal-owned database",
        };
        assert!(
            format!("{error:#}").contains(expected),
            "{fault}: {error:#}"
        );
        second.stop(&hooks::stop_ctx()).await?;
        query.stop(&hooks::stop_ctx()).await?;
    }
    Ok(())
}

/// A journal keeps replaying across DDL that keeps every element ID:
/// changes to tables it does not capture, new tables and added columns, from
/// outside while stopped or through the source. Dropping a captured table
/// through the source is refused and rolled back.
#[tokio::test(flavor = "current_thread")]
async fn durable_journal_survives_additive_ddl_and_refuses_orphaning_element_ids() -> Result<()> {
    for selected in [json!(["items"]), json!([])] {
        let directory = tempfile::tempdir()?;
        let port = free_port()?;
        let owner = progress();
        let mut consumer = query(directory.path(), owner.clone()).await?;
        consumer.start(&hooks::start_ctx()).await?;
        let mut settings = config(directory.path(), Some(port));
        settings["tables"] = selected.clone();
        let mut producer = source(settings.clone(), owner.clone()).await?;
        producer.start(&hooks::start_ctx()).await?;
        execute(
            port,
            &[
                "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)",
                "INSERT INTO items VALUES(1,'first')",
            ],
        )
        .await?;
        apply(&mut consumer, next(&mut producer).await?).await?;
        producer.stop(&hooks::stop_ctx()).await?;
        drop(producer);

        // External DDL while stopped: an uncaptured (or newly captured)
        // table with an index, and a column on the captured table.
        rusqlite::Connection::open(directory.path().join("source.db"))?.execute_batch(
            "CREATE TABLE audit(id INTEGER PRIMARY KEY, note TEXT);
             CREATE INDEX audit_note ON audit(note);
             ALTER TABLE items ADD COLUMN extra TEXT;",
        )?;
        let mut producer = source(settings, owner.clone()).await?;
        producer.start(&hooks::start_ctx()).await?;
        // DDL through the source in its own transaction, then a write that
        // uses it.
        execute(port, &["ALTER TABLE items ADD COLUMN more TEXT"]).await?;
        execute(
            port,
            &["INSERT INTO items(id,value,extra,more) VALUES(2,'second','x','y')"],
        )
        .await?;
        apply(&mut consumer, next(&mut producer).await?).await?;
        assert_eq!(
            rows(&consumer).await,
            vec![
                json!({"id": 1, "value": "first"}),
                json!({"id": 2, "value": "second"}),
            ]
        );
        let error = refused(port, &["DROP TABLE items"]).await?;
        assert!(error.contains("dropped or renamed"), "{error}");
        assert_eq!(
            read(port, "SELECT count(*) AS n FROM items").await?[0]["n"],
            json!(2),
            "the drop rolled back"
        );
        // A table the source does not capture may be dropped, but never
        // renamed onto a reserved journal name.
        if selected != json!([]) {
            refused(
                port,
                &["ALTER TABLE audit RENAME TO __drasi_journal_shadow"],
            )
            .await?;
            execute(port, &["DROP TABLE audit"]).await?;
        }
        producer.stop(&hooks::stop_ctx()).await?;
        consumer.stop(&hooks::stop_ctx()).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn query_deprovision_cannot_silently_resume_after_sqlite_history_retirement() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let port = free_port()?;
    let owner = progress();
    let mut consumer = query(directory.path(), owner.clone()).await?;
    consumer.start(&hooks::start_ctx()).await?;
    let mut producer = source(config(directory.path(), Some(port)), owner).await?;
    producer.start(&hooks::start_ctx()).await?;
    execute(
        port,
        &[
            "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)",
            "INSERT INTO items VALUES(1,'retained data')",
        ],
    )
    .await?;
    apply(&mut consumer, next(&mut producer).await?).await?;
    read(port, "SELECT 1").await?;
    producer.stop(&hooks::stop_ctx()).await?;
    assert_eq!(journal_state(directory.path())?, (1, 1, 0));
    consumer.stop(&hooks::stop_ctx()).await?;
    consumer.dispose(&hooks::erase_ctx()).await?;
    drop(consumer);
    drop(producer);

    let owner = progress();
    let mut consumer = query(directory.path(), owner.clone()).await?;
    consumer.start(&hooks::start_ctx()).await?;
    let mut producer = source(config(directory.path(), None), owner).await?;
    let error = producer
        .start(&hooks::start_ctx())
        .await
        .expect_err("missing retired cursor");
    assert!(
        format!("{error:#}").contains("no cursor for already retired history"),
        "{error:#}"
    );
    producer.stop(&hooks::stop_ctx()).await?;
    consumer.stop(&hooks::stop_ctx()).await?;
    assert_eq!(journal_state(directory.path())?, (1, 1, 0));
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn reduced_limits_and_corrupt_records_never_discard_or_publish_retained_transactions(
) -> Result<()> {
    for fault in ["count", "bytes", "payload", "identity"] {
        let directory = tempfile::tempdir()?;
        let port = free_port()?;
        let owner = progress();
        let mut consumer = query(directory.path(), owner.clone()).await?;
        consumer.start(&hooks::start_ctx()).await?;
        let mut producer = source(config(directory.path(), Some(port)), owner.clone()).await?;
        producer.start(&hooks::start_ctx()).await?;
        execute(
            port,
            &["CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)"],
        )
        .await?;
        execute(port, &["INSERT INTO items VALUES(1,'first')"]).await?;
        execute(port, &["INSERT INTO items VALUES(2,'second')"]).await?;
        producer.stop(&hooks::stop_ctx()).await?;
        drop(producer);
        let before = journal_state(directory.path())?;
        let mut settings = config(directory.path(), None);
        match fault {
            "count" => settings["maxJournalTransactions"] = 1.into(),
            "bytes" => settings["maxJournalBytes"] = 1.into(),
            "payload" | "identity" => {
                let connection = rusqlite::Connection::open(directory.path().join("source.db"))?;
                if fault == "payload" {
                    connection.execute("UPDATE __drasi_journal_outbox_v1 SET payload=zeroblob(length(payload)) WHERE sequence=1", [])?;
                } else {
                    connection.execute(
                        "UPDATE __drasi_journal_state_v1 SET epoch=?1",
                        [uuid::Uuid::new_v4().to_string()],
                    )?;
                }
            }
            _ => unreachable!(),
        }
        let mut producer = source(settings, owner).await?;
        match producer.start(&hooks::start_ctx()).await {
            Err(error) => assert!(
                format!("{error:#}").contains("exceeds configured limits"),
                "{fault}: {error:#}"
            ),
            Ok(()) => {
                let error = next(&mut producer)
                    .await
                    .expect_err("invalid record must not publish");
                if fault == "identity" {
                    assert!(
                        format!("{error:#}").contains("identity is damaged"),
                        "{error:#}"
                    );
                }
            }
        }
        producer.stop(&hooks::stop_ctx()).await?;
        // A stopped plugin query serves no result snapshot.
        assert!(rows(&consumer).await.is_empty(), "{fault}");
        consumer.stop(&hooks::stop_ctx()).await?;
        assert_eq!(journal_state(directory.path())?, before, "{fault}");
    }
    Ok(())
}

const EXIT_MODE: &str = "DRASI_SQLITE_REPLAY_EXIT_MODE";
const EXIT_PATH: &str = "DRASI_SQLITE_REPLAY_EXIT_PATH";
const EXIT_PORT: &str = "DRASI_SQLITE_REPLAY_EXIT_PORT";

/// The child process of `actual_process_exits_recover_sql_and_replay_at_each_commit_boundary`:
/// a no-op unless that test re-executes this binary.
#[tokio::test(flavor = "current_thread")]
async fn sqlite_process_exit_child() -> Result<()> {
    let Ok(mode) = std::env::var(EXIT_MODE) else {
        return Ok(());
    };
    let path = std::env::var(EXIT_PATH)?;
    let path = Path::new(&path);
    let port: u16 = std::env::var(EXIT_PORT)?.parse()?;
    let progress = progress();
    let mut query = query(path, progress.clone()).await?;
    query.start(&hooks::start_ctx()).await?;
    let mut source = source(config(path, Some(port)), progress).await?;
    source.start(&hooks::start_ctx()).await?;
    execute(
        port,
        &["CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT)"],
    )
    .await?;
    if mode == "uncommitted" {
        // The insert runs, then a statement that outlives the exit keeps its
        // transaction open: the process exits before the commit.
        let request = tokio::spawn(execute(
            port,
            &[
                "INSERT INTO items VALUES(1,'uncommitted')",
                "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<10000000000) SELECT count(*) FROM c",
            ],
        ));
        tokio::time::sleep(Duration::from_millis(500)).await;
        anyhow::ensure!(
            !request.is_finished(),
            "the transaction ended before the exit"
        );
        std::process::exit(84);
    }
    anyhow::ensure!(
        mode == "committed" || mode == "consumed",
        "unknown exit boundary"
    );
    execute(
        port,
        &[
            "INSERT INTO items VALUES(1,'first')",
            "UPDATE items SET value='final'",
        ],
    )
    .await?;
    if mode == "consumed" {
        apply(&mut query, next(&mut source).await?).await?;
    }
    std::process::exit(84);
}

#[tokio::test(flavor = "current_thread")]
async fn actual_process_exits_recover_sql_and_replay_at_each_commit_boundary() -> Result<()> {
    for mode in ["uncommitted", "committed", "consumed"] {
        let directory = tempfile::tempdir()?;
        let port = free_port()?;
        let mut child = tokio::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "sqlite_process_exit_child", "--nocapture"])
            .env(EXIT_MODE, mode)
            .env(EXIT_PATH, directory.path())
            .env(EXIT_PORT, port.to_string())
            .kill_on_drop(true)
            .spawn()?;
        assert_eq!(
            timeout(Duration::from_secs(30), child.wait())
                .await??
                .code(),
            Some(84),
            "{mode}"
        );
        let progress = progress();
        let mut query = query(directory.path(), progress.clone()).await?;
        query.start(&hooks::start_ctx()).await?;
        let mut source = source(config(directory.path(), Some(port)), progress).await?;
        source.start(&hooks::start_ctx()).await?;
        if mode == "committed" {
            apply(&mut query, next(&mut source).await?).await?;
        } else {
            assert!(
                timeout(Duration::from_millis(40), source.next())
                    .await
                    .is_err(),
                "{mode}"
            );
        }
        let stored = read(port, "SELECT id FROM items").await?;
        source.stop(&hooks::stop_ctx()).await?;
        if mode == "uncommitted" {
            assert!(stored.is_empty(), "{stored:?}");
            assert!(rows(&query).await.is_empty());
            assert_eq!(journal_state(directory.path())?, (0, 0, 0));
        } else {
            assert_eq!(stored, [json!({"id": 1})]);
            assert_eq!(rows(&query).await, [json!({"id":1,"value":"final"})]);
            assert_eq!(journal_state(directory.path())?, (1, 1, 0));
        }
        query.stop(&hooks::stop_ctx()).await?;
    }
    Ok(())
}
