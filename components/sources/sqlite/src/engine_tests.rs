// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared SQLite engine driven through the source's Rust handle: identity,
//! transaction isolation, the authorizer, bounds, deadlines and worker
//! fencing.

use super::*;
use drasi_plugin_sdk::contracts::{
    component::lifecycle::{CancellationToken, OperationScope, StopMode},
    runtime::workers::WorkerCleanupError,
    ComponentId, FailureKind, OutputEnvelope, SourceProgressProvider, SourceProgressSnapshot,
    SourceProgressUpdates, SourceProgressView, SourceTransactionCodec, SourceTransactionLimits,
    StreamId,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    lifecycle::{StartContext, StopContext},
    PluginComponent, PluginSource,
};
use drasi_sqlite_common::execution::journal;
use std::{
    num::{NonZeroU64, NonZeroUsize},
    time::Duration,
};
use tokio::{
    sync::{oneshot, watch},
    time::timeout,
};

pub(crate) const SOURCE_ID: &str = "64bf4c56-178d-5ff8-940a-9748059b65fe";

/// A query's committed progress, owned by the test.
pub(crate) struct Owner {
    graph: String,
    id: ComponentId,
    state: watch::Sender<Arc<SourceProgressSnapshot>>,
}

impl Owner {
    pub(crate) fn view(
        graph: &str,
        id: ComponentId,
        state: SourceProgressSnapshot,
    ) -> SourceProgressView {
        SourceProgressView::new(Arc::new(Self {
            graph: graph.into(),
            id,
            state: watch::channel(Arc::new(state)).0,
        }))
    }
}

impl SourceProgressProvider for Owner {
    fn graph_id(&self) -> &str {
        &self.graph
    }
    fn component_id(&self) -> &ComponentId {
        &self.id
    }
    fn snapshot(&self) -> Result<Arc<SourceProgressSnapshot>> {
        Ok(self.state.borrow().clone())
    }
    fn subscribe(&self) -> Result<Box<dyn SourceProgressUpdates>> {
        Ok(Box::new(self.state.subscribe()))
    }
}

fn scope(name: &str, deadline: Option<Duration>) -> OperationScope {
    OperationScope::new(
        name,
        "sqlite-engine-test",
        1,
        deadline.map(|deadline| tokio::time::Instant::now() + deadline),
        CancellationToken::new(),
    )
}

fn start_ctx() -> StartContext {
    StartContext::new(scope("start", Some(Duration::from_secs(10))), None)
}

/// A Drain without a host deadline, so the configured shutdown timeout bounds it.
fn stop_ctx() -> StopContext {
    StopContext::new(scope("stop", None), StopMode::Drain)
}

fn config(output: SqliteOutput) -> SqliteConfig {
    SqliteConfig {
        path: None,
        tables: Vec::new(),
        table_keys: Vec::new(),
        output,
        replay: None,
        transactions: SourceTransactionLimits {
            max_changes: NonZeroUsize::new(32).unwrap(),
            max_bytes: NonZeroUsize::new(1 << 20).unwrap(),
            max_duration_ms: NonZeroU64::new(5000).unwrap(),
        },
        max_sql_bytes: NonZeroUsize::new(1 << 16).unwrap(),
        command_capacity: NonZeroUsize::new(4).unwrap(),
        output_capacity: NonZeroUsize::new(4).unwrap(),
        shutdown_timeout_ms: NonZeroU64::new(5000).unwrap(),
    }
}
fn source(config: SqliteConfig) -> Result<SqliteSource> {
    SqliteSource::new(
        ComponentId::try_new(SOURCE_ID)?,
        StreamId::try_new("changes")?,
        config,
    )
}
async fn next(source: &mut SqliteSource) -> Result<OutputEnvelope> {
    timeout(Duration::from_secs(2), source.next())
        .await??
        .context("source ended")
}
async fn no_output(source: &mut SqliteSource) {
    assert!(timeout(Duration::from_millis(20), source.next())
        .await
        .is_err());
}
fn decode(
    output: &OutputEnvelope,
    mode: SqliteOutput,
    limits: SourceTransactionLimits,
) -> Result<Vec<SourceChange>> {
    Ok(match mode {
        SqliteOutput::Changes => GraphChangeCodec::decode_changes(&output.envelope)?,
        SqliteOutput::Transactions => {
            SourceTransactionCodec::decode(&output.envelope, limits)?.into_changes()
        }
    })
}

async fn worker_schema_is_actual_bounded_and_generation_scoped() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut settings = config(SqliteOutput::Changes);
    settings.path = Some(directory.path().join("schema.db"));
    settings.table_keys = vec![crate::TableKey {
        table: "items".into(),
        key_columns: vec!["code".into()],
    }];
    let mut source = source(settings)?;
    let sql = source.handle();
    assert!(
        sql.describe_schema().await.is_err(),
        "constructor must not open SQLite"
    );
    source.start(&mut start_ctx()).await?;
    assert!(sql.describe_schema().await?.is_empty());
    sql.execute(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,code TEXT NOT NULL,value REAL,raw BLOB)",
    )
    .await?;
    let schema = {
        let waiting = source.next();
        tokio::pin!(waiting);
        timeout(Duration::from_secs(2), async {
            tokio::select! {
                result = &mut waiting => anyhow::bail!("DDL must not publish a data event: {result:?}"),
                result = sql.describe_schema() => result,
            }
        }).await??
    };
    assert_eq!(schema.nodes.len(), 1);
    assert_eq!(schema.nodes[0].label, "items");
    assert_eq!(
        schema.nodes[0]
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect::<Vec<_>>(),
        ["id", "code", "value", "raw"]
    );
    assert!(schema.nodes[0].properties[1]
        .description
        .as_ref()
        .is_some_and(|description| description.contains("element key")));
    let old_worker = sql.bind_to_current_worker().await?;
    source.stop(&stop_ctx()).await?;
    source.start(&mut start_ctx()).await?;
    assert!(
        old_worker.describe_schema().await.is_err(),
        "retired schema client cannot rebind"
    );
    assert_eq!(sql.describe_schema().await?, schema);
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn worker_schema_current_thread() -> Result<()> {
    worker_schema_is_actual_bounded_and_generation_scoped().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_schema_multi_thread() -> Result<()> {
    worker_schema_is_actual_bounded_and_generation_scoped().await
}

#[test]
fn cursor_order_validates_journal_epochs_and_logical_positions() -> Result<()> {
    let source = ComponentId::try_new("70e337a1-4f44-5f7b-b47e-7452e3c9c2ed")?;
    let policy = journal::position_policy(&source)?;
    let epoch = uuid::Uuid::new_v4();
    let first = journal::identity(epoch, 2)?;
    let next = journal::identity(epoch, 10)?;
    assert!(policy.is_after(&next, &first)?);
    assert!(!policy.is_after(&first, &next)?);
    assert!(!policy.is_after(&first, &first)?);
    assert!(policy
        .is_after(&next, &journal::identity(uuid::Uuid::new_v4(), 2)?)
        .is_err());
    assert!(policy.is_after(b"invalid", &first).is_err());
    assert!(policy
        .is_after(br#"{"version":2,"epoch":"invalid","sequence":1}"#, &first)
        .is_err());
    // The journal mode gives this rule to every subscriber; volatile modes
    // have no journal positions to order.
    assert!(self::source(config(SqliteOutput::Changes))?
        .input_position_policy()
        .is_none());
    let mut journal = config(SqliteOutput::Transactions);
    // Construction opens no file.
    journal.path = Some("ordering-rule.db".into());
    journal.replay = Some(drasi_sqlite_common::execution::SqliteReplayConfig {
        max_transactions: NonZeroUsize::new(4).unwrap(),
        max_bytes: NonZeroUsize::new(1 << 16).unwrap(),
        stopped_history_limit_bytes: None,
    });
    let stream = StreamId::try_new("changes")?;
    let replay = SqliteSource::build(
        source_id(),
        crate::config::SourceConfig::from_engine(&stream, &journal)?,
        crate::component::Progress::Single(Owner::view(
            "graph",
            ComponentId::try_new("3f79afd1-493c-5244-9192-130ea10d824f")?,
            SourceProgressSnapshot::default(),
        )),
    )?;
    let declared = replay
        .input_position_policy()
        .context("journal ordering rule")?;
    assert_eq!(
        declared.key(),
        &drasi_plugin_sdk::contracts::SourceProgressKey::Source(source_id())
    );
    assert!(declared.is_after(&next, &first)?);
    Ok(())
}

fn source_id() -> ComponentId {
    ComponentId::try_new(SOURCE_ID).expect("fixture UUID")
}

#[test]
fn configuration_rejects_incompatible_bounds() {
    for invalid in [
        "commands",
        "outputs",
        "sql",
        "duration",
        "duplicate",
        "reserved",
    ] {
        let mut settings = config(SqliteOutput::Transactions);
        match invalid {
            "commands" => settings.command_capacity = NonZeroUsize::new(1).expect("positive"),
            "outputs" => {
                settings.output_capacity =
                    NonZeroUsize::new(tokio::sync::Semaphore::MAX_PERMITS + 1).expect("positive")
            }
            "sql" => {
                settings.max_sql_bytes = NonZeroUsize::new(i32::MAX as usize + 1).expect("positive")
            }
            "duration" => {
                settings.transactions.max_duration_ms =
                    NonZeroU64::new(i32::MAX as u64 + 1).expect("positive")
            }
            "duplicate" => settings.tables = vec!["items".into(), "items".into()],
            "reserved" => settings.tables = vec!["__DRASI_private".into()],
            _ => unreachable!(),
        }
        assert!(settings.validate().is_err(), "{invalid}");
        assert!(source(settings).is_err(), "{invalid}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn rest_sql_handles_are_fenced_to_their_original_database_worker() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut settings = config(SqliteOutput::Changes);
    settings.path = Some(directory.path().join("source.db"));
    let mut source = source(settings)?;
    source.start(&mut start_ctx()).await?;
    let live = source.handle();
    let bound = live.bind_to_current_worker().await?;
    bound
        .execute("CREATE TABLE items(id INTEGER PRIMARY KEY)")
        .await?;
    source.stop(&stop_ctx()).await?;
    source.start(&mut start_ctx()).await?;
    assert!(bound.execute("INSERT INTO items VALUES(1)").await.is_err());
    live.execute("INSERT INTO items VALUES(2)").await?;
    assert_eq!(
        serde_json::to_value(live.query("SELECT id FROM items").await?)?,
        serde_json::json!([{"id":2}])
    );
    let output = next(&mut source).await?;
    assert_eq!(GraphChangeCodec::decode_changes(&output.envelope)?.len(), 1);
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[test]
fn explicit_key_configuration_is_validated_without_changing_default_bindings() -> Result<()> {
    let settings = config(SqliteOutput::Changes);
    let serialized = serde_json::to_value(&settings)?;
    assert!(serialized.get("table_keys").is_none());
    assert_eq!(
        serde_json::from_value::<SqliteConfig>(serialized)?,
        settings
    );
    let source_id = ComponentId::try_new("64bf4c56-178d-5ff8-940a-9748059b65fe")?;
    let output = StreamId::try_new("changes")?;
    let query_id = ComponentId::try_new("25bb17f9-d478-549e-8d5b-dfcc952a37a1")?;
    let owner = Owner::view("test", query_id.clone(), SourceProgressSnapshot::default());
    let original = serde_json::to_string(&(
        1u32,
        source_id.as_str(),
        output.as_str(),
        "test",
        query_id.as_str(),
        Vec::<String>::new(),
    ))?;
    assert_eq!(
        journal::binding(&settings, &source_id, &output, &owner, false)?,
        original
    );
    assert_eq!(
        journal::binding(&settings, &source_id, &output, &owner, true)?,
        serde_json::to_string(&("coordinated-v1", &original))?,
    );
    let mut keyed = settings.clone();
    keyed.table_keys = vec![crate::TableKey {
        table: "items".into(),
        key_columns: vec!["code".into()],
    }];
    keyed.validate()?;
    assert_ne!(
        journal::binding(&keyed, &source_id, &output, &owner, false)?,
        original
    );
    for invalid in [
        "empty-table",
        "reserved-table",
        "duplicate-table",
        "empty-key",
        "duplicate-key",
        "unselected",
    ] {
        let mut config = keyed.clone();
        match invalid {
            "empty-table" => config.table_keys[0].table.clear(),
            "reserved-table" => config.table_keys[0].table = "__drasi_reserved".into(),
            "duplicate-table" => config.table_keys.push(config.table_keys[0].clone()),
            "empty-key" => config.table_keys[0].key_columns.clear(),
            "duplicate-key" => config.table_keys[0].key_columns.push("CODE".into()),
            "unselected" => config.tables = vec!["other".into()],
            _ => unreachable!(),
        }
        assert!(config.validate().is_err(), "{invalid}");
        assert!(source(config).is_err(), "{invalid}");
    }
    Ok(())
}

async fn configured_keys() -> Result<()> {
    for mode in [SqliteOutput::Changes, SqliteOutput::Transactions] {
        for primary_key in [false, true] {
            let mut settings = config(mode);
            settings.table_keys = vec![crate::TableKey {
                table: "items".into(),
                key_columns: vec!["CODE".into()],
            }];
            let limits = settings.transactions;
            let mut source = source(settings)?;
            source.start(&mut start_ctx()).await?;
            let handle = source.handle();
            let result = async {
                let primary_key = if primary_key { "PRIMARY KEY" } else { "" };
                handle
                    .execute_batch(format!(
                    "CREATE TABLE items(id INTEGER {primary_key}, code TEXT UNIQUE, value TEXT);
                     INSERT INTO items VALUES(1,'first:key','one');"
                ))
                    .await?;
                let decode = |output: OutputEnvelope| decode(&output, mode, limits);
                let inserted = decode(next(&mut source).await?)?;
                assert_eq!(inserted.len(), 1);
                let reference = inserted[0].reference().clone();
                let key: serde_json::Value = serde_json::from_str(
                    reference
                        .element_id
                        .strip_prefix("sqlite:v1:")
                        .context("typed SQLite identity")?,
                )?;
                assert_eq!(
                    key,
                    serde_json::json!(["items", {"code":["text","first:key"]}])
                );
                handle.execute("UPDATE items SET id=2").await?;
                let updated = decode(next(&mut source).await?)?;
                assert!(matches!(&updated[..],
                    [SourceChange::Update { element, .. }] if element.reference() == &reference));
                handle.execute("UPDATE items SET code='second:key'").await?;
                let changed = decode(next(&mut source).await?)?;
                assert!(matches!(&changed[..], [
                    SourceChange::Delete { metadata },
                    SourceChange::Insert { element },
                ] if metadata.reference == reference && element.reference() != &reference));
                assert!(handle
                    .execute("UPDATE items SET code=NULL, value='lost'")
                    .await
                    .is_err());
                assert_eq!(
                    serde_json::to_value(handle.query("SELECT code,value FROM items").await?)?,
                    serde_json::json!([{"code":"second:key","value":"one"}])
                );
                no_output(&mut source).await;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let cleanup = source.stop(&stop_ctx()).await;
            result?;
            cleanup?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn all_shadowed_rowid_aliases_require_explicit_keys() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("shadowed.db");
    rusqlite::Connection::open(&path)?
        .execute_batch("CREATE TABLE items(id INTEGER, rowid TEXT, _rowid_ TEXT, oid TEXT);")?;
    let mut settings = config(SqliteOutput::Changes);
    settings.path = Some(path);
    let mut rejected = source(settings.clone())?;
    let error = rejected
        .start(&mut start_ctx())
        .await
        .expect_err("rowid must not be confused with a user column");
    assert!(
        format!("{error:#}").contains("configure explicit key columns"),
        "{error:#}"
    );
    rejected.stop(&stop_ctx()).await?;
    settings.table_keys = vec![crate::TableKey {
        table: "items".into(),
        key_columns: vec!["id".into()],
    }];
    let mut source = source(settings)?;
    source.start(&mut start_ctx()).await?;
    source
        .handle()
        .execute("INSERT INTO items VALUES(1,'rowid','_rowid_','oid')")
        .await?;
    let changes = GraphChangeCodec::decode_changes(&next(&mut source).await?.envelope)?;
    assert_eq!(changes.len(), 1);
    assert!(changes[0].reference().element_id.starts_with("sqlite:v1:"));
    source.stop(&stop_ctx()).await?;
    Ok(())
}

async fn keyless_rowids() -> Result<()> {
    use drasi_plugin_sdk::types::models::Element;
    for mode in [SqliteOutput::Changes, SqliteOutput::Transactions] {
        let settings = config(mode);
        let limits = settings.transactions;
        let mut source = source(settings)?;
        source.start(&mut start_ctx()).await?;
        let handle = source.handle();
        let result = async {
            handle.execute_batch(
                "CREATE TABLE items(id INTEGER, rowid TEXT, _rowid_ TEXT, value TEXT);
                 INSERT INTO items(oid,id,rowid,_rowid_,value) VALUES(-7,1,'user-rowid','user-alias','before');",
            ).await?;
            let decode = |output: OutputEnvelope| decode(&output, mode, limits);
            let inserted = decode(next(&mut source).await?)?;
            let [SourceChange::Insert { element: Element::Node { metadata, properties } }] = &inserted[..] else {
                anyhow::bail!("expected one rowid insert");
            };
            assert_eq!(metadata.reference.element_id.as_ref(), "sqlite:rowid:v1:[\"items\",-7]");
            assert_eq!(properties.get("rowid").map(serde_json::Value::from), Some("user-rowid".into()));
            assert_eq!(properties.get("_rowid_").map(serde_json::Value::from), Some("user-alias".into()));
            assert!(properties.get("oid").is_none(), "physical rowid must not become a synthetic property");
            let first = metadata.reference.clone();
            handle.execute("UPDATE items SET id=2,value='after'").await?;
            let updated = decode(next(&mut source).await?)?;
            assert!(matches!(&updated[..], [SourceChange::Update { element, .. }] if element.reference() == &first));
            handle.execute("UPDATE items SET oid=42").await?;
            let moved = decode(next(&mut source).await?)?;
            assert!(matches!(&moved[..], [
                SourceChange::Delete { metadata },
                SourceChange::Insert { element },
            ] if metadata.reference == first && element.reference().element_id.as_ref() == "sqlite:rowid:v1:[\"items\",42]"));
            handle.execute("DELETE FROM items").await?;
            let deleted = decode(next(&mut source).await?)?;
            assert!(matches!(&deleted[..], [SourceChange::Delete { metadata }]
                if metadata.reference.element_id.as_ref() == "sqlite:rowid:v1:[\"items\",42]"));
            Ok::<_, anyhow::Error>(())
        }.await;
        let cleanup = source.stop(&stop_ctx()).await;
        result?;
        cleanup?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn rowids_preserve_keyless_rows_and_shadowed_properties_current_thread() -> Result<()> {
    keyless_rowids().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rowids_preserve_keyless_rows_and_shadowed_properties_multi_thread() -> Result<()> {
    keyless_rowids().await
}

#[tokio::test(flavor = "current_thread")]
async fn configured_keys_validate_actual_columns_before_admission() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("input.db");
    let database = rusqlite::Connection::open(&path)?;
    database.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT);
        INSERT INTO items VALUES(1,'retained');",
    )?;
    drop(database);
    let mut settings = config(SqliteOutput::Changes);
    settings.path = Some(path.clone());
    settings.table_keys = vec![crate::TableKey {
        table: "items".into(),
        key_columns: vec!["missing".into()],
    }];
    let mut source = source(settings)?;
    let error = source
        .start(&mut start_ctx())
        .await
        .expect_err("unknown key column cannot be ignored");
    assert!(
        format!("{error:#}").contains("key column 'missing'"),
        "{error:#}"
    );
    assert!(source
        .handle()
        .execute("UPDATE items SET value='lost'")
        .await
        .is_err());
    source.stop(&stop_ctx()).await?;
    let retained: String = rusqlite::Connection::open(&path)?.query_row(
        "SELECT value FROM items WHERE id=1",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(retained, "retained");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn explicit_keys_drive_live_identity_and_key_changes_current_thread() -> Result<()> {
    configured_keys().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_keys_drive_live_identity_and_key_changes_multi_thread() -> Result<()> {
    configured_keys().await
}

#[tokio::test(flavor = "current_thread")]
async fn both_modes_publish_only_after_the_isolated_scope_commits() -> Result<()> {
    for mode in [SqliteOutput::Changes, SqliteOutput::Transactions] {
        let config = config(mode);
        let limits = config.transactions;
        let mut source = source(config)?;
        source.start(&mut start_ctx()).await?;
        let handle = source.handle();
        handle
            .execute("CREATE TABLE items(id INTEGER PRIMARY KEY, value TEXT)")
            .await?;
        let (entered, started) = oneshot::channel();
        let (finish, resume) = oneshot::channel();
        let mut transaction = Box::pin(handle.transaction(|tx| async move {
            tx.execute("INSERT INTO items VALUES(1,'initial')").await?;
            tx.execute("UPDATE items SET value='final' WHERE id=1")
                .await?;
            entered.send(()).unwrap();
            resume.await?;
            Ok(())
        }));
        tokio::select! { result = &mut transaction => panic!("{result:?}"), result = started => result? }
        no_output(&mut source).await;
        let other = handle.query("SELECT value FROM items");
        tokio::pin!(other);
        assert!(timeout(Duration::from_millis(20), &mut other)
            .await
            .is_err());
        finish.send(()).unwrap();
        transaction.await?;
        assert_eq!(
            serde_json::to_value(other.await?)?,
            serde_json::json!([{"value":"final"}])
        );
        let output = next(&mut source).await?;
        let changes = decode(&output, mode, limits)?;
        assert_eq!(changes.len(), 2);
        source.stop(&stop_ctx()).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancellation_rolls_back_and_revokes_escaped_handles_before_other_work() -> Result<()> {
    let mut source = source(config(SqliteOutput::Transactions))?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle
        .execute("CREATE TABLE items(id INTEGER PRIMARY KEY)")
        .await?;
    let (entered, captured) = oneshot::channel();
    let mut transaction = Box::pin(handle.transaction(|tx| async move {
        tx.execute("INSERT INTO items VALUES(1)").await?;
        entered.send(tx).ok().context("capture closed")?;
        std::future::pending::<Result<()>>().await
    }));
    let tx = tokio::select! { result = &mut transaction => panic!("{result:?}"), result = captured => result? };
    let mut pending = Vec::new();
    for _ in 0..4 {
        let mut query = Box::pin(handle.query("SELECT id FROM items"));
        assert!(timeout(Duration::from_millis(5), &mut query).await.is_err());
        pending.push(query);
    }
    drop(pending);
    drop(transaction);
    assert!(tx.execute("INSERT INTO items VALUES(2)").await.is_err());
    assert!(handle.query("SELECT id FROM items").await?.is_empty());
    no_output(&mut source).await;
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn caught_statement_errors_and_failed_commits_never_publish_or_leave_rows() -> Result<()> {
    let mut source = source(config(SqliteOutput::Transactions))?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY);
         CREATE TABLE children(id INTEGER PRIMARY KEY, parent INTEGER REFERENCES items(id) DEFERRABLE INITIALLY DEFERRED);"
    ).await?;
    let result = handle
        .transaction(|tx| async move {
            tx.execute("INSERT INTO items VALUES(1)").await?;
            assert!(tx
                .execute("INSERT OR FAIL INTO items VALUES(2),(2)")
                .await
                .is_err());
            Ok(())
        })
        .await;
    assert!(result.is_err());
    assert!(handle.query("SELECT * FROM items").await?.is_empty());
    assert!(handle
        .execute("INSERT INTO children VALUES(1,999)")
        .await
        .is_err());
    assert!(handle.query("SELECT * FROM children").await?.is_empty());
    no_output(&mut source).await;
    handle.execute("INSERT INTO items VALUES(3)").await?;
    next(&mut source).await?;
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn parsed_savepoints_and_key_changes_preserve_exact_committed_changes() -> Result<()> {
    let config = config(SqliteOutput::Transactions);
    let limits = config.transactions;
    let mut source = source(config)?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle
        .execute("CREATE TABLE items(id TEXT PRIMARY KEY, value TEXT)")
        .await?;
    handle
        .transaction(|tx| async move {
            tx.execute_batch(
                "INSERT INTO items VALUES('a','one');
             /* quoted identifier */ SAVEPOINT \"outer point\";
             INSERT INTO items VALUES('b','two');
             SAVEPOINT \"inner point\";
             INSERT INTO items VALUES('c','three');
             RELEASE \"outer point\";
             SAVEPOINT \"outer point\";
             INSERT INTO items VALUES('d','four');
             ROLLBACK TO \"outer point\";
             RELEASE \"outer point\";
             UPDATE items SET id='new:a' WHERE id='a';",
            )
            .await?;
            Ok(())
        })
        .await?;
    assert_eq!(handle.query("SELECT id FROM items").await?.len(), 3);
    let output = next(&mut source).await?;
    let changes = SourceTransactionCodec::decode(&output.envelope, limits)?.into_changes();
    assert_eq!(changes.len(), 5);
    assert!(matches!(&changes[3], SourceChange::Delete { .. }));
    assert!(matches!(&changes[4], SourceChange::Insert { .. }));
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn authorizer_denies_raw_boundaries_and_query_mutations() -> Result<()> {
    let mut source = source(config(SqliteOutput::Changes))?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle
        .execute("CREATE TABLE items(id INTEGER PRIMARY KEY)")
        .await?;
    for sql in [
        "BEGIN",
        "END",
        "COMMIT",
        "ROLLBACK",
        "/* comment */ END TRANSACTION",
        "PRAGMA foreign_keys=OFF",
        "ATTACH ':memory:' AS extra",
    ] {
        assert!(
            handle
                .execute_batch(format!("INSERT INTO items VALUES(1); {sql};"))
                .await
                .is_err(),
            "{sql}"
        );
        assert!(handle.query("SELECT * FROM items").await?.is_empty());
    }
    assert!(handle
        .query("INSERT INTO items VALUES(1) RETURNING id")
        .await
        .is_err());
    assert!(handle
        .query("SELECT 1; INSERT INTO items VALUES(1)")
        .await
        .is_err());
    assert!(handle.query("SAVEPOINT outside_scope").await.is_err());
    assert!(handle
        .transaction(|tx| async move {
            tx.execute("INSERT INTO items VALUES(1)").await?;
            assert!(tx.query("SAVEPOINT query_escape").await.is_err());
            Ok(())
        })
        .await
        .is_err());
    assert!(handle.query("SELECT * FROM items").await?.is_empty());
    no_output(&mut source).await;
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn stop_rolls_back_a_scope_and_old_handles_cannot_reach_replacement() -> Result<()> {
    let directory = tempfile::TempDir::new()?;
    let mut config = config(SqliteOutput::Transactions);
    config.path = Some(directory.path().join("source.db"));
    let mut source = source(config)?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle
        .execute("CREATE TABLE items(id INTEGER PRIMARY KEY)")
        .await?;
    let (entered, captured) = oneshot::channel();
    let (finish, resume) = oneshot::channel();
    let mut transaction = Box::pin(handle.transaction(|tx| async move {
        tx.execute("INSERT INTO items VALUES(1)").await?;
        entered.send(tx.clone()).ok().context("capture closed")?;
        resume.await?;
        tx.execute("INSERT INTO items VALUES(2)").await?;
        Ok(())
    }));
    let tx = tokio::select! { result = &mut transaction => panic!("{result:?}"), result = captured => result? };
    // Drain would let the open scope finish; Abort rolls it back.
    source
        .stop(&StopContext::new(scope("abort", None), StopMode::Abort))
        .await?;
    source.start(&mut start_ctx()).await?;
    assert!(tx.execute("INSERT INTO items VALUES(3)").await.is_err());
    finish.send(()).unwrap();
    assert!(transaction.await.is_err());
    assert!(handle.query("SELECT id FROM items").await?.is_empty());
    handle.execute("INSERT INTO items VALUES(4)").await?;
    next(&mut source).await?;
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn oversized_capture_is_rejected_atomically_and_increased_limits_allow_retry() -> Result<()> {
    let directory = tempfile::TempDir::new()?;
    let mut config = config(SqliteOutput::Transactions);
    config.path = Some(directory.path().join("source.db"));
    config.transactions.max_changes = NonZeroUsize::new(1).unwrap();
    let mut first = source(config.clone())?;
    first.start(&mut start_ctx()).await?;
    first
        .handle()
        .execute("CREATE TABLE items(id INTEGER PRIMARY KEY)")
        .await?;
    assert!(first
        .handle()
        .execute("INSERT INTO items VALUES(1),(2)")
        .await
        .is_err());
    assert!(first
        .handle()
        .query("SELECT * FROM items")
        .await?
        .is_empty());
    no_output(&mut first).await;
    first.stop(&stop_ctx()).await?;
    config.transactions.max_changes = NonZeroUsize::new(2).unwrap();
    let mut second = source(config)?;
    second.start(&mut start_ctx()).await?;
    second
        .handle()
        .execute("INSERT INTO items VALUES(1),(2)")
        .await?;
    next(&mut second).await?;
    second.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn local_validation_errors_also_abort_a_scope_even_when_caught() -> Result<()> {
    let mut source = source(config(SqliteOutput::Transactions))?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle
        .execute("CREATE TABLE items(id INTEGER PRIMARY KEY)")
        .await?;
    for sql in ["SELECT \0".to_string(), "x".repeat(65537)] {
        assert!(handle
            .transaction(|tx| async move {
                tx.execute("INSERT INTO items VALUES(1)").await?;
                assert!(tx.execute(sql).await.is_err());
                Ok(())
            })
            .await
            .is_err());
        assert!(handle.query("SELECT * FROM items").await?.is_empty());
    }
    no_output(&mut source).await;
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn idle_scopes_and_expensive_queries_obey_real_execution_deadlines() -> Result<()> {
    let mut config = config(SqliteOutput::Transactions);
    config.transactions.max_duration_ms = NonZeroU64::new(60).unwrap();
    let mut source = source(config)?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle
        .execute("CREATE TABLE items(id INTEGER PRIMARY KEY)")
        .await?;
    let (entered, ready) = oneshot::channel();
    let (finish, resume) = oneshot::channel();
    let mut transaction = Box::pin(handle.transaction(|tx| async move {
        tx.execute("INSERT INTO items VALUES(1)").await?;
        entered.send(()).unwrap();
        resume.await?;
        Ok(())
    }));
    tokio::select! { result = &mut transaction => panic!("{result:?}"), result = ready => result? }
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert!(handle.query("SELECT * FROM items").await?.is_empty());
    finish.send(()).unwrap();
    assert!(transaction
        .await
        .unwrap_err()
        .to_string()
        .contains("deadline"));
    let began = tokio::time::Instant::now();
    assert!(timeout(Duration::from_secs(2), handle.query(
        "WITH RECURSIVE numbers(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM numbers WHERE x<1000000000) SELECT sum(x) FROM numbers"
    )).await?.is_err());
    assert!(began.elapsed() >= Duration::from_millis(60));
    let began = tokio::time::Instant::now();
    let error = timeout(
        Duration::from_secs(2),
        handle.transaction(|_| std::future::pending::<Result<()>>()),
    )
    .await?
    .unwrap_err();
    assert!(error.to_string().contains("deadline"));
    assert!(began.elapsed() >= Duration::from_millis(60));
    no_output(&mut source).await;
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn keys_cover_without_rowid_composites_blobs_and_cascades() -> Result<()> {
    let config = config(SqliteOutput::Transactions);
    let limits = config.transactions;
    let mut source = source(config)?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle.execute_batch(
        "CREATE TABLE items(a TEXT,b TEXT,PRIMARY KEY(a,b)) WITHOUT ROWID;
         CREATE TABLE blobs(id PRIMARY KEY);
         CREATE TABLE parent(id INTEGER PRIMARY KEY);
         CREATE TABLE child(id INTEGER PRIMARY KEY,parent INTEGER REFERENCES parent(id) ON DELETE CASCADE);"
    ).await?;
    handle.execute_batch(
        "INSERT INTO items VALUES('a:b','c'),('a','b:c');
         INSERT INTO blobs VALUES(X'61'),('YQ==');
         INSERT INTO parent VALUES(1); INSERT INTO child VALUES(1,1); DELETE FROM parent WHERE id=1;"
    ).await?;
    let changes =
        SourceTransactionCodec::decode(&next(&mut source).await?.envelope, limits)?.into_changes();
    assert_eq!(changes.len(), 8);
    let references: std::collections::BTreeSet<_> = changes[..4]
        .iter()
        .map(|change| change.reference().element_id.to_string())
        .collect();
    assert_eq!(
        references.len(),
        4,
        "composite and BLOB/text keys must not collide"
    );
    assert!(handle.query("SELECT * FROM child").await?.is_empty());
    assert!(handle
        .query("SELECT 1 AS duplicate,2 AS duplicate")
        .await
        .is_err());
    assert!(handle
        .execute("INSERT INTO blobs VALUES(NULL)")
        .await
        .is_err());
    assert!(handle
        .execute("INSERT INTO items VALUES(CAST(X'ff' AS TEXT),'bad')")
        .await
        .is_err());
    no_output(&mut source).await;
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn panicked_callback_rolls_back_before_the_next_handle_operation() -> Result<()> {
    let mut source = source(config(SqliteOutput::Transactions))?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle
        .execute("CREATE TABLE items(id INTEGER PRIMARY KEY)")
        .await?;
    let writer = handle.clone();
    let callback = tokio::spawn(async move {
        writer
            .transaction(|tx| async move {
                tx.execute("INSERT INTO items VALUES(1)").await?;
                panic!("SQLite callback panic");
                #[allow(unreachable_code)]
                Result::<()>::Ok(())
            })
            .await
    });
    assert!(callback.await.unwrap_err().is_panic());
    assert!(handle.query("SELECT * FROM items").await?.is_empty());
    no_output(&mut source).await;
    source.stop(&stop_ctx()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_and_timed_out_stop_retains_a_submitted_commit() -> Result<()> {
    let directory = tempfile::TempDir::new()?;
    let mut config = config(SqliteOutput::Changes);
    config.path = Some(directory.path().join("source.db"));
    config.shutdown_timeout_ms = NonZeroU64::new(30).unwrap();
    let mut source = source(config)?;
    source.start(&mut start_ctx()).await?;
    let handle = source.handle();
    handle
        .execute("CREATE TABLE items(id INTEGER PRIMARY KEY)")
        .await?;
    let reader = rusqlite::Connection::open(directory.path().join("source.db"))?;
    reader.execute_batch("BEGIN")?;
    reader.query_row("SELECT count(*) FROM items", [], |row| {
        row.get::<_, usize>(0)
    })?;
    let mut write = Box::pin(handle.execute("INSERT INTO items VALUES(1)"));
    assert!(timeout(Duration::from_millis(30), &mut write)
        .await
        .is_err());
    assert!(timeout(Duration::from_millis(1), source.stop(&stop_ctx()))
        .await
        .is_err());
    let began = tokio::time::Instant::now();
    let error = source.stop(&stop_ctx()).await.unwrap_err();
    assert_eq!(error.kind(), FailureKind::Transient);
    assert!(
        matches!(
            error.source_error().downcast_ref::<WorkerCleanupError>(),
            Some(WorkerCleanupError::TimedOut { .. })
        ),
        "{error:#}"
    );
    assert!(began.elapsed() >= Duration::from_millis(30));
    assert!(
        source.start(&mut start_ctx()).await.is_err(),
        "a retained worker must be joined before restart"
    );
    reader.execute_batch("COMMIT")?;
    assert_eq!(timeout(Duration::from_secs(2), &mut write).await??, 1);
    source.stop(&stop_ctx()).await?;
    assert_eq!(
        reader.query_row("SELECT count(*) FROM items", [], |row| row
            .get::<_, usize>(0))?,
        1
    );
    source.start(&mut start_ctx()).await?;
    assert_eq!(handle.query("SELECT * FROM items").await?.len(), 1);
    source.stop(&stop_ctx()).await?;
    Ok(())
}

/// A journal source re-reads its journal for a returning subscriber: its
/// re-read check answers whether the records after a position are still
/// retained, without waiting for the worker, and a re-read request (the
/// port view pinned back, `reread_generation` raised) resends the records
/// after that position with their own numbers. While no worker runs the
/// journal (the source is starting or stopped), the check reads the file.
#[tokio::test(flavor = "current_thread")]
async fn a_journal_source_re_reads_for_a_returning_subscriber() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    rusqlite::Connection::open(&path)?
        .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY, value TEXT NOT NULL)")?;
    let mut settings = config(SqliteOutput::Transactions);
    settings.path = Some(path);
    settings.replay = Some(drasi_sqlite_common::execution::SqliteReplayConfig {
        max_transactions: NonZeroUsize::new(16).unwrap(),
        max_bytes: NonZeroUsize::new(1 << 16).unwrap(),
        stopped_history_limit_bytes: None,
    });
    let ready = SourceProgressSnapshot {
        ready: true,
        admitting: true,
        recovered: true,
        persistent: true,
        ..SourceProgressSnapshot::default()
    };
    let owner = Arc::new(Owner {
        graph: "graph".into(),
        id: ComponentId::try_new("3f79afd1-493c-5244-9192-130ea10d824f")?,
        state: watch::channel(Arc::new(ready.clone())).0,
    });
    let stream = StreamId::try_new("changes")?;
    let mut source = SqliteSource::build(
        source_id(),
        crate::config::SourceConfig::from_engine(&stream, &settings)?,
        crate::component::Progress::Single(SourceProgressView::new(owner.clone())),
    )?;
    let check = PluginSource::reread_check(&source).context("journal re-read check")?;
    source.start(&mut start_ctx()).await?;
    let result = async {
        let handle = source.handle();
        let mut sent = Vec::new();
        for value in 1..=3 {
            handle
                .execute(format!("INSERT INTO items VALUES({value},'v')"))
                .await?;
            let output = next(&mut source).await?;
            let transaction =
                SourceTransactionCodec::decode(&output.envelope, settings.transactions)?;
            sent.push(journal::position_of(transaction.position())?);
        }
        let epoch = sent[0].0;
        assert_eq!(sent, [(epoch, 1), (epoch, 2), (epoch, 3)]);
        assert!(check.can_reread(&after(epoch, 0)?).await?);
        assert!(!check.can_reread(&after(uuid::Uuid::new_v4(), 0)?).await?);
        // A subscriber returns at 1: the view is pinned there and asks for
        // a re-read. Record 1 is retired; 2 and 3 are sent again.
        let mut pinned = ready.clone();
        pinned.reread_generation = 1;
        pinned.checkpoints.insert(
            drasi_plugin_sdk::contracts::SourceProgressKey::Source(source_id()),
            drasi_plugin_sdk::types::interface::SourceCheckpoint::new(
                1,
                Some(journal::identity(epoch, 1)?),
            ),
        );
        owner.state.send_replace(Arc::new(pinned));
        for expected in [2, 3] {
            let output = next(&mut source).await?;
            let transaction =
                SourceTransactionCodec::decode(&output.envelope, settings.transactions)?;
            assert_eq!(
                journal::position_of(transaction.position())?,
                (epoch, expected)
            );
        }
        no_output(&mut source).await;
        assert!(
            !check.can_reread(&after(epoch, 0)?).await?,
            "record 1 is retired"
        );
        assert!(check.can_reread(&after(epoch, 1)?).await?);
        Ok::<_, anyhow::Error>(epoch)
    }
    .await;
    source.stop(&stop_ctx()).await?;
    let epoch = result?;
    assert!(
        check.can_reread(&after(epoch, 1)?).await?,
        "read from the file"
    );
    assert!(!check.can_reread(&after(epoch, 0)?).await?);
    assert!(!check.can_reread(&after(uuid::Uuid::new_v4(), 1)?).await?);
    Ok(())
}

fn after(epoch: uuid::Uuid, sequence: u64) -> Result<drasi_plugin_sdk::contracts::SourceCatchUp> {
    Ok(drasi_plugin_sdk::contracts::SourceCatchUp::new(
        source_id(),
        &drasi_plugin_sdk::types::interface::SourceCheckpoint::new(
            sequence,
            Some(journal::identity(epoch, sequence)?),
        ),
    ))
}
