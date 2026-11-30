// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Live MySQL tests (containers, `#[ignore]`) for the shared engine and
//! the plugin's declared factories. Engine behaviour is driven through the
//! test-only in-process adapters in `support`; graph tests build their sources
//! from the shipped plugin factories.

// The suite was written as unit tests, where the workspace permits unwrap.
#![allow(clippy::unwrap_used)]

use anyhow::{Context, Result};
use drasi_core::models::SourceChange;
use drasi_lib::computation::v1::{
    ComponentId, ComputationComponent, EnvelopeSource, GraphChangeCodec, SourceTransactionCodec,
    SourceTransactionLimits, StreamId,
};
use drasi_mysql_common::replication::{
    binlog, catalog, connection, file_number, MySqlConfig, MySqlConnectionConfig, MySqlOutput,
    MySqlRetention, MySqlServerError, MySqlStartPosition, MySqlTlsMode,
};
use shared_tests::fixture_attribution::{Attribution, Fixture};
use std::{
    num::{NonZeroU32, NonZeroU64, NonZeroUsize},
    time::Duration,
};
use support::{lifecycle_ctx, MySqlSnapshot, MySqlSource};
use testcontainers::{runners::AsyncRunner, ContainerRequest, ImageExt};
use testcontainers_modules::mysql::Mysql;
#[path = "live_replication/binding.rs"]
mod binding;
#[path = "live_replication/catch_up.rs"]
mod catch_up;
#[path = "live_replication/plugin.rs"]
mod plugin;
#[path = "live_replication/production.rs"]
mod production;
#[path = "live_replication/rows.rs"]
mod rows;
#[path = "live_replication/snapshot.rs"]
mod snapshot;
#[path = "live_replication/support/mod.rs"]
mod support;

/// The fixture source recorded in container attribution.
const FIXTURE_SOURCE: &str = "components/sources/mysql/tests/live_replication.rs";

async fn start_mysql_fixture(
    mut request: ContainerRequest<Mysql>,
    fixture_source: &'static str,
) -> Result<testcontainers::ContainerAsync<Mysql>> {
    let attribution = Attribution::from_env(Fixture::new(
        "mysql",
        request.descriptor(),
        fixture_source,
        1,
    ))?;
    if let Some(owner) = &attribution {
        request = request
            .with_container_name(owner.container_name(1))
            .with_labels(owner.labels(1));
        owner.record_intent(1)?;
    }
    let container = request.start().await?;
    if let Some(owner) = &attribution {
        owner.record_started(1, container.id())?;
    }
    Ok(container)
}

fn config(port: u16, output: MySqlOutput) -> MySqlConfig {
    MySqlConfig {
        connection: MySqlConnectionConfig {
            host: "127.0.0.1".into(),
            port,
            database: "test".into(),
            user: "root".into(),
            password: "root".into(),
            ssl_mode: MySqlTlsMode::Disabled,
            tls_ca_pem: None,
            tls_client_cert_pem: None,
            tls_client_key_pem: None,
            server_id: NonZeroU32::new(874).unwrap(),
            heartbeat_interval_ms: NonZeroU64::new(100).unwrap(),
        },
        tables: vec!["items".into()],
        table_keys: Vec::new(),
        start: MySqlStartPosition::End,
        output,
        replay: None,
        transactions: SourceTransactionLimits {
            max_changes: NonZeroUsize::new(20).unwrap(),
            max_bytes: NonZeroUsize::new(1024 * 1024).unwrap(),
            max_duration_ms: NonZeroU64::new(5000).unwrap(),
        },
        max_protocol_bytes: NonZeroUsize::new(1024 * 1024).unwrap(),
        io_timeout_ms: NonZeroU64::new(5000).unwrap(),
        reconnect_budget_ms: 0,
    }
}

#[test]
fn settings_reject_unsafe_replay_and_redact_passwords() -> Result<()> {
    let mut config = config(3306, MySqlOutput::Changes);
    config.validate()?;
    assert!(!format!("{:?}", config.connection).contains("password: \"root\""));
    config.replay = Some(MySqlRetention::Server);
    assert!(config.validate().is_err());
    config.output = MySqlOutput::Transactions;
    assert!(config.validate().is_err());
    config.start = MySqlStartPosition::Position {
        file: "mysql-bin.000001".into(),
        position: 4,
    };
    config.validate()?;
    let mut names = config.clone();
    names.tables = vec!["t".repeat(64)];
    names.validate()?;
    names.tables = vec!["t".repeat(65)];
    assert!(names.validate().is_err());
    names.tables = vec!["items".into()];
    names.connection.database = "d".repeat(65);
    assert!(names.validate().is_err());
    config.connection.tls_ca_pem = Some("x".repeat(65537));
    assert!(config.validate().is_err());
    for file in [
        "../mysql-bin.000001",
        "mysql-bin.000000",
        "mysql-bin.1",
        "mysql-bin.4294967296",
    ] {
        assert!(file_number(file).is_err());
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Docker"]
async fn owned_source_emits_complete_transactions_and_fast_changes() -> Result<()> {
    let request = Mysql::default()
        .with_env_var("MYSQL_DATABASE", "test")
        .with_env_var("MYSQL_ROOT_PASSWORD", "root")
        .with_cmd(vec![
            "--log-bin=mysql-bin",
            "--binlog-format=ROW",
            "--binlog-row-image=FULL",
            "--binlog-row-metadata=FULL",
            "--server-id=1",
        ]);
    let container = start_mysql_fixture(request, FIXTURE_SOURCE).await?;
    let port = container.get_host_port_ipv4(3306).await?;
    let settings = config(port, MySqlOutput::Transactions);
    let mut admin = connection::Connection::connect(
        &settings.connection,
        settings.max_protocol_bytes.get(),
        settings.timeout(),
    )
    .await?;
    admin
        .execute("CREATE TABLE items (id VARBINARY(8) PRIMARY KEY, value VARCHAR(80) NOT NULL)")
        .await?;
    let mut source = MySqlSource::new(
        ComponentId::try_new("334de629-0dc2-56d8-a5a8-7c5475721769")?,
        StreamId::try_new("mysql-changes")?,
        settings.clone(),
        None,
    )?;
    source.start(&lifecycle_ctx::start()).await?;
    admin.execute("BEGIN").await?;
    admin
        .execute("INSERT INTO items VALUES (X'00FF', 'first'), (X'0100', 'second')")
        .await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), source.next())
            .await
            .is_err()
    );
    admin.execute("COMMIT").await?;
    let envelope = tokio::time::timeout(Duration::from_secs(5), source.next())
        .await??
        .context("transaction")?;
    let changes =
        SourceTransactionCodec::decode(&envelope.envelope, settings.transactions)?.into_changes();
    assert_eq!(changes.len(), 2);
    assert!(changes
        .iter()
        .all(|change| matches!(change, SourceChange::Insert { .. })));
    let old = changes[0].get_reference().clone();
    admin
        .execute("UPDATE items SET id=X'AA00' WHERE id=X'00FF'")
        .await?;
    let envelope = tokio::time::timeout(Duration::from_secs(5), source.next())
        .await??
        .context("key update")?;
    let changes =
        SourceTransactionCodec::decode(&envelope.envelope, settings.transactions)?.into_changes();
    assert_eq!(changes.len(), 2);
    assert!(matches!(&changes[0], SourceChange::Delete { metadata } if metadata.reference == old));
    assert!(matches!(&changes[1], SourceChange::Insert { .. }));
    assert_ne!(changes[1].get_reference(), &old);
    source.stop(&lifecycle_ctx::stop()).await?;
    source.start(&lifecycle_ctx::start()).await?;
    admin.execute("DELETE FROM items").await?;
    let envelope = tokio::time::timeout(Duration::from_secs(5), source.next())
        .await??
        .context("delete")?;
    assert_eq!(
        SourceTransactionCodec::decode(&envelope.envelope, settings.transactions)?
            .into_changes()
            .len(),
        2
    );
    source.stop(&lifecycle_ctx::stop()).await?;
    let mut fast = MySqlSource::new(
        ComponentId::try_new("334de629-0dc2-56d8-a5a8-7c5475721769")?,
        StreamId::try_new("mysql-fast")?,
        config(port, MySqlOutput::Changes),
        None,
    )?;
    assert_eq!(fast.recovery_contract(), Default::default());
    assert!(fast.recovery_progress().is_none());
    fast.start(&lifecycle_ctx::start()).await?;
    admin
        .execute("INSERT INTO items VALUES (X'FF00', 'fast')")
        .await?;
    let envelope = tokio::time::timeout(Duration::from_secs(5), fast.next())
        .await??
        .context("fast change")?;
    assert_eq!(
        envelope.envelope.changes().schema(),
        GraphChangeCodec::schema().descriptor()
    );
    fast.stop(&lifecycle_ctx::stop()).await?;
    admin.close().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "invoked by the process-exit qualification parent"]
async fn mysql_process_exit_helper() -> Result<()> {
    let Ok(point) = std::env::var("DRASI_MYSQL_CRASH_POINT") else {
        return Ok(());
    };
    anyhow::ensure!(
        matches!(point.as_str(), "before" | "after"),
        "invalid MySQL crash point"
    );
    let config: MySqlConfig = serde_json::from_str(&std::env::var("DRASI_MYSQL_CRASH_CONFIG")?)?;
    let path = std::env::var("DRASI_MYSQL_CRASH_PATH")?;
    let owner = progress()?;
    let mut query = query(std::path::Path::new(&path), owner.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut source = source(config, owner)?;
    source.start(&lifecycle_ctx::start()).await?;
    let transaction = next(&mut source).await?;
    if point == "after" {
        apply(&mut query, transaction).await?;
    }
    std::process::exit(83);
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Docker"]
async fn process_exit_before_and_after_commit_recovers_complete_query_state() -> Result<()> {
    for point in ["before", "after"] {
        let mut database = Database::new(MySqlRetention::UntilProcessed).await?;
        let path = tempfile::tempdir()?;
        database.admin.execute("BEGIN").await?;
        database
            .admin
            .execute("INSERT INTO items VALUES (1, 'first')")
            .await?;
        database
            .admin
            .execute("UPDATE items SET value='final' WHERE id=1")
            .await?;
        database.admin.execute("COMMIT").await?;
        let output = tokio::time::timeout(
            Duration::from_secs(20),
            tokio::process::Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "mysql_process_exit_helper",
                    "--nocapture",
                ])
                .env("DRASI_MYSQL_CRASH_POINT", point)
                .env(
                    "DRASI_MYSQL_CRASH_CONFIG",
                    serde_json::to_string(&database.settings)?,
                )
                .env("DRASI_MYSQL_CRASH_PATH", path.path())
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        anyhow::ensure!(
            output.status.code() == Some(83),
            "MySQL crash helper did not reach {point}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let owner = progress()?;
        let mut query = query(path.path(), owner.clone()).await?;
        query.start(&lifecycle_ctx::start()).await?;
        assert_eq!(
            query.results().snapshot()?.rows.len(),
            usize::from(point == "after")
        );
        database
            .admin
            .execute("INSERT INTO items VALUES (2, 'offline')")
            .await?;
        let mut source = source(database.settings, owner)?;
        source.start(&lifecycle_ctx::start()).await?;
        if point == "before" {
            apply(&mut query, next(&mut source).await?).await?;
        }
        apply(&mut query, next(&mut source).await?).await?;
        assert_eq!(query.results().snapshot()?.rows.len(), 2);
        source.stop(&lifecycle_ctx::stop()).await?;
        query.stop(&lifecycle_ctx::stop()).await?;
        database.admin.close().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Docker"]
async fn retention_and_schema_failures_do_not_modify_server_settings_or_checkpoint() -> Result<()> {
    let mut database = Database::new(MySqlRetention::UntilProcessed).await?;
    let path = tempfile::tempdir()?;
    let owner = progress()?;
    let mut query = query(path.path(), owner.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut source = source(database.settings, owner.clone())?;
    if !database
        .admin
        .query("SHOW GLOBAL VARIABLES LIKE 'expire_logs_days'")
        .await?
        .values
        .is_empty()
    {
        database
            .admin
            .execute("SET GLOBAL expire_logs_days=1")
            .await?;
        assert!(source
            .start(&lifecycle_ctx::start())
            .await
            .unwrap_err()
            .to_string()
            .contains("expiry disabled"));
        source.stop(&lifecycle_ctx::stop()).await?;
        let expiry = database
            .admin
            .query("SELECT @@global.expire_logs_days")
            .await?;
        assert_eq!(catalog::field(&expiry.values[0], 0)?, "1");
        database
            .admin
            .execute("SET GLOBAL expire_logs_days=0")
            .await?;
    }
    database
        .admin
        .execute("SET GLOBAL binlog_expire_logs_seconds=3600")
        .await?;
    assert!(source
        .start(&lifecycle_ctx::start())
        .await
        .unwrap_err()
        .to_string()
        .contains("expiry disabled"));
    source.stop(&lifecycle_ctx::stop()).await?;
    let expiry = database
        .admin
        .query("SELECT @@global.binlog_expire_logs_seconds")
        .await?;
    assert_eq!(catalog::field(&expiry.values[0], 0)?, "3600");
    assert!(owner.snapshot().checkpoints.is_empty());
    if !database
        .admin
        .query("SHOW GLOBAL VARIABLES LIKE 'binlog_expire_logs_auto_purge'")
        .await?
        .values
        .is_empty()
    {
        database
            .admin
            .execute("SET GLOBAL binlog_expire_logs_auto_purge=OFF")
            .await?;
        source.start(&lifecycle_ctx::start()).await?;
        source.stop(&lifecycle_ctx::stop()).await?;
        database
            .admin
            .execute("SET GLOBAL binlog_expire_logs_auto_purge=ON")
            .await?;
    }
    database
        .admin
        .execute("SET GLOBAL binlog_expire_logs_seconds=0")
        .await?;
    source.start(&lifecycle_ctx::start()).await?;
    database
        .admin
        .execute("INSERT INTO items VALUES (1, 'original')")
        .await?;
    apply(&mut query, next(&mut source).await?).await?;
    let checkpoint = owner.snapshot().checkpoints.clone();
    // A key type change fences with a typed schema change and leaves the
    // committed cursor untouched; restarting is refused for the same reason.
    database
        .admin
        .execute("ALTER TABLE items MODIFY id BIGINT NOT NULL")
        .await?;
    assert!(next(&mut source)
        .await
        .unwrap_err()
        .to_string()
        .contains("schema changed incompatibly"));
    assert_eq!(owner.snapshot().checkpoints, checkpoint);
    source.stop(&lifecycle_ctx::stop()).await?;
    assert!(source
        .start(&lifecycle_ctx::start())
        .await
        .unwrap_err()
        .to_string()
        .contains("schema changed incompatibly"));
    source.stop(&lifecycle_ctx::stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.admin.close().await?;
    Ok(())
}

struct Database {
    _container: testcontainers::ContainerAsync<Mysql>,
    admin: connection::Connection,
    settings: MySqlConfig,
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Docker"]
async fn column_types_preserve_values_and_unsupported_types_fail_before_streaming() -> Result<()> {
    use drasi_core::models::ElementValue;
    use drasi_core::models::ElementValue::Integer;
    let mut database = Database::new(MySqlRetention::Server).await?;
    database.admin.execute("DROP TABLE items").await?;
    database
        .admin
        .execute(
            "CREATE TABLE items (
        id INT PRIMARY KEY, ti TINYINT, sm SMALLINT, mi MEDIUMINT, bi BIGINT,
        u BIGINT UNSIGNED, z INT UNSIGNED ZEROFILL, f FLOAT, d DOUBLE, de DECIMAL(12,2),
        yr YEAR, da DATE, tm TIME(6), dt DATETIME(6), ts TIMESTAMP(6),
        c CHAR(3), v VARCHAR(80), tx TEXT, b BINARY(3), vb VARBINARY(8), bl BLOB,
        bits BIT(9), en ENUM('not unsigned value','second'), st SET('red','green'),
        js JSON, absent INT NULL)",
        )
        .await?;
    database.settings.replay = None;
    database.settings.start = MySqlStartPosition::End;
    let mut source = MySqlSource::new(
        ComponentId::try_new("334de629-0dc2-56d8-a5a8-7c5475721769")?,
        StreamId::try_new("types")?,
        database.settings.clone(),
        None,
    )?;
    source.start(&lifecycle_ctx::start()).await?;
    database
        .admin
        .execute(
            "INSERT INTO items VALUES (
        1, -128, -32768, -8388608, -9, 18446744073709551615, 7, 1.25, 2.5, 1234.50,
        2026, '2026-01-02', '12:34:56.123456', '2026-01-02 12:34:56.123456',
        '2026-01-02 12:34:56.123456', 'xy', CONVERT(0x636166C3A9 USING utf8mb4),
        'text', X'00FF', X'00FF', X'FF01', b'111111111', 'not unsigned value',
        'red,green', '{\"value\":[1,true,null]}', NULL)",
        )
        .await?;
    let envelope = next(&mut source).await?;
    let changes =
        SourceTransactionCodec::decode(&envelope.envelope, database.settings.transactions)?
            .into_changes();
    let [SourceChange::Insert { element }] = changes.as_slice() else {
        anyhow::bail!("expected one complete typed row");
    };
    for (name, value) in [
        ("ti", ElementValue::Integer(-128)),
        ("sm", ElementValue::Integer(-32768)),
        ("mi", ElementValue::Integer(-8388608)),
        ("bi", ElementValue::Integer(-9)),
        ("u", ElementValue::String("18446744073709551615".into())),
        ("z", ElementValue::Integer(7)),
        ("f", ElementValue::Float(1.25.into())),
        ("d", ElementValue::Float(2.5.into())),
        ("de", ElementValue::String("1234.50".into())),
        ("yr", ElementValue::Integer(2026)),
        ("da", ElementValue::String("2026-01-02 00:00:00".into())),
        ("tm", ElementValue::String("012:34:56.123456".into())),
        (
            "dt",
            ElementValue::String("2026-01-02 12:34:56.123456".into()),
        ),
        (
            "ts",
            ElementValue::String("2026-01-02 12:34:56.123456".into()),
        ),
        ("c", ElementValue::String("xy".into())),
        ("tx", ElementValue::String("text".into())),
        ("v", ElementValue::String("caf\u{e9}".into())),
        (
            "b",
            ElementValue::List(vec![Integer(0), Integer(255), Integer(0)]),
        ),
        ("vb", ElementValue::List(vec![Integer(0), Integer(255)])),
        ("bl", ElementValue::List(vec![Integer(255), Integer(1)])),
        ("bits", ElementValue::List(vec![Integer(1), Integer(255)])),
        ("en", ElementValue::String("not unsigned value".into())),
        ("st", ElementValue::String("red,green".into())),
        (
            "js",
            ElementValue::String("{\"value\":[1,true,null]}".into()),
        ),
        ("absent", ElementValue::Null),
    ] {
        assert_eq!(element.get_property(name), &value, "{name}");
    }
    database.admin.execute("FLUSH BINARY LOGS").await?;
    database
        .admin
        .execute("UPDATE items SET mi=-1, yr=0, tm='-123:45:56.000001', b=X'00' WHERE id=1")
        .await?;
    let envelope = next(&mut source).await?;
    let changes =
        SourceTransactionCodec::decode(&envelope.envelope, database.settings.transactions)?
            .into_changes();
    let [SourceChange::Update { element, .. }] = changes.as_slice() else {
        anyhow::bail!("expected a complete typed update after binlog rotation");
    };
    assert_eq!(element.get_property("mi"), &Integer(-1));
    assert_eq!(element.get_property("yr"), &Integer(0));
    assert_eq!(
        element.get_property("tm"),
        &ElementValue::String("-123:45:56.000001".into())
    );
    assert_eq!(
        element.get_property("b"),
        &ElementValue::List(vec![Integer(0), Integer(0), Integer(0)])
    );
    source.stop(&lifecycle_ctx::stop()).await?;
    let (_, catalog) = catalog::inspect(&mut database.admin, &database.settings).await?;
    let mut cursor = database.admin.cursor("SELECT * FROM items").await?;
    catalog::validate_snapshot_columns(&catalog["items"], &cursor.columns)?;
    let mut changed = cursor.columns.clone();
    changed[0] = changed[0].clone().with_name(b"renamed");
    assert!(catalog::validate_snapshot_columns(&catalog["items"], &changed).is_err());
    changed[0] = cursor.columns[0].clone().with_flags(
        cursor.columns[0].flags() ^ mysql_common::constants::ColumnFlags::UNSIGNED_FLAG,
    );
    assert!(catalog::validate_snapshot_columns(&catalog["items"], &changed).is_err());
    let row = database
        .admin
        .fetch(&mut cursor)
        .await?
        .context("snapshot type row")?;
    let initial =
        drasi_mysql_common::decoder::MySqlDecoder::new(source.descriptor().id().as_str(), &[])
            .snapshot_element(
                "test",
                "items",
                &cursor.columns,
                row,
                &["id".into()],
                element.get_metadata().effective_from,
                database.settings.max_protocol_bytes.get(),
            )?;
    assert_eq!(initial.get_reference(), element.get_reference());
    for column in &cursor.columns {
        let name = std::str::from_utf8(column.name_ref())?;
        assert_eq!(
            initial.get_property(name),
            element.get_property(name),
            "snapshot/stream mapping: {name}"
        );
    }
    assert!(database.admin.fetch(&mut cursor).await?.is_none());
    database.admin.close_cursor(cursor).await?;
    database.admin.execute("DROP TABLE items").await?;
    database
        .admin
        .execute("CREATE TABLE items (id VARCHAR(64), PRIMARY KEY (id(8)))")
        .await?;
    // Spatial types are supported; a prefix primary key is refused before
    // any row is streamed.
    assert!(source
        .start(&lifecycle_ctx::start())
        .await
        .unwrap_err()
        .to_string()
        .contains("full-column primary keys"));
    source.stop(&lifecycle_ctx::stop()).await?;
    database.admin.close().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_start_closes_owned_handshake_and_requires_cleanup_before_retry() -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let settings = config(listener.local_addr()?.port(), MySqlOutput::Changes);
    let mut source = MySqlSource::new(
        ComponentId::try_new("93512f85-f44f-5305-95b6-2da879375a03")?,
        StreamId::try_new("changes")?,
        settings,
        None,
    )?;
    let (start, peer) = tokio::join!(
        tokio::time::timeout(
            Duration::from_millis(50),
            source.start(lifecycle_ctx::held(lifecycle_ctx::start()))
        ),
        async {
            let (mut socket, _) = listener.accept().await?;
            socket.write_all(&[100, 0]).await?;
            let mut byte = [0];
            anyhow::ensure!(
                socket.read(&mut byte).await? == 0,
                "cancelled handshake retained its socket"
            );
            Result::<()>::Ok(())
        }
    );
    assert!(start.is_err());
    peer?;
    assert!(source
        .start(&lifecycle_ctx::start())
        .await
        .unwrap_err()
        .to_string()
        .contains("cleanup"));
    source.stop(&lifecycle_ctx::stop()).await?;
    Ok(())
}

impl Database {
    async fn new(retention: MySqlRetention) -> Result<Self> {
        let request = Mysql::default()
            .with_env_var("MYSQL_DATABASE", "test")
            .with_env_var("MYSQL_ROOT_PASSWORD", "root")
            .with_cmd(vec![
                "--log-bin=mysql-bin",
                "--binlog-format=ROW",
                "--binlog-row-image=FULL",
                "--binlog-row-metadata=FULL",
                "--server-id=1",
                "--binlog-expire-logs-seconds=0",
            ]);
        let container = start_mysql_fixture(request, FIXTURE_SOURCE).await?;
        let port = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(port) = container.ports().await?.map_to_host_port_ipv4(3306) {
                    return Result::<u16>::Ok(port);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .with_context(|| {
            format!(
                "MySQL fixture {} did not publish its IPv4 port",
                container.id()
            )
        })??;
        let mut settings = config(port, MySqlOutput::Transactions);
        let mut admin = connection::Connection::connect(
            &settings.connection,
            settings.max_protocol_bytes.get(),
            settings.timeout(),
        )
        .await?;
        admin
            .execute("CREATE TABLE items (id INT PRIMARY KEY, value VARCHAR(80) NOT NULL)")
            .await?;
        let statement = if admin.version >= (8, 4, 0) {
            "SHOW BINARY LOG STATUS"
        } else {
            "SHOW MASTER STATUS"
        };
        let rows = admin.query(statement).await?;
        settings.start = MySqlStartPosition::Position {
            file: catalog::field(&rows.values[0], 0)?.to_string(),
            position: catalog::field(&rows.values[0], 1)?.parse()?,
        };
        settings.replay = Some(retention);
        Ok(Self {
            _container: container,
            admin,
            settings,
        })
    }
}

fn progress() -> Result<std::sync::Arc<drasi_lib::computation::v1::QuerySourceProgress>> {
    Ok(std::sync::Arc::new(
        drasi_lib::computation::v1::QuerySourceProgress::new(
            "plugin-mysql",
            ComponentId::try_new("b0e6fdc2-2ec6-5c2c-ad55-b7f65a302c81")?,
        )?,
    ))
}

/// The settings of a [`LiveQuery`], applied when its plugin component is built.
#[derive(Clone)]
struct LiveQuerySettings {
    definition: drasi_lib::computation::v1::ContinuousQueryDefinition,
    instance: String,
    recovery: drasi_lib::computation::v1::QueryRecoveryPolicy,
    transactions: Option<SourceTransactionLimits>,
    progress: Option<std::sync::Arc<drasi_lib::computation::v1::QuerySourceProgress>>,
    bootstrap: Option<std::sync::Arc<dyn drasi_lib::computation::v1::ComputationBootstrapProvider>>,
    /// Bootstrap through the graph's bootstrap lane instead of a bound
    /// provider.
    graph_bootstrap: bool,
}

/// A continuous query from the query plugin's indexed query factory,
/// configured like the former in-process query: its settings are applied
/// before first use, and starting it directly initializes it first. Other
/// component operations reach the plugin component itself.
pub(crate) struct LiveQuery {
    settings: LiveQuerySettings,
    provider: std::sync::Arc<dyn drasi_core::computation::ComputationIndexProvider>,
    // Present except while a reconfiguration replaces it: a query's progress
    // owner accepts one writer at a time.
    proxy: Option<drasi_host_sdk::computation::PluginComponentProxy>,
    initialized: bool,
    // A rejected configuration or bootstrap binding, reported when the query
    // starts: as with the former in-process query, the settings are checked
    // together, so a recovery policy may wait for its bootstrap provider.
    rejected: Option<anyhow::Error>,
}

impl LiveQuery {
    pub(crate) fn new(
        definition: drasi_lib::computation::v1::ContinuousQueryDefinition,
        provider: std::sync::Arc<dyn drasi_core::computation::ComputationIndexProvider>,
    ) -> Result<Self> {
        let settings = LiveQuerySettings {
            instance: definition.graph_id.clone(),
            definition,
            recovery: drasi_lib::computation::v1::QueryRecoveryPolicy::Strict,
            transactions: None,
            progress: None,
            bootstrap: None,
            graph_bootstrap: false,
        };
        let proxy = Some(Self::construct(&settings, &provider)?);
        Ok(Self {
            settings,
            provider,
            proxy,
            initialized: false,
            rejected: None,
        })
    }

    fn construct(
        settings: &LiveQuerySettings,
        provider: &std::sync::Arc<dyn drasi_core::computation::ComputationIndexProvider>,
    ) -> Result<drasi_host_sdk::computation::PluginComponentProxy> {
        use drasi_lib::computation::v1::{ComputationQueryLanguage, QueryRecoveryPolicy};
        let plugin = drasi_host_sdk::computation::PluginLibrary::from_definition(
            drasi_transformer_query::plugin()?,
        )?;
        let factory = plugin
            .factories()
            .iter()
            .find(|factory| {
                factory.metadata().implementation.name.as_ref() == "drasi.query/indexed"
            })
            .context("indexed query factory")?;
        let definition = &settings.definition;
        let mut configuration = serde_json::json!({
            "query": definition.query,
            "language": match definition.language {
                ComputationQueryLanguage::Cypher => "cypher",
                ComputationQueryLanguage::Gql => "gql",
            },
            "stream": definition.output_stream.as_str(),
            "outboxCapacity": definition.outbox_capacity.get(),
            "volatile": provider.is_volatile(),
            "bootstrap": settings.bootstrap.is_some() || settings.graph_bootstrap,
            "recovery": match settings.recovery {
                QueryRecoveryPolicy::Strict => "strict",
                QueryRecoveryPolicy::AutoReset => "auto_reset",
            },
        });
        if let Some(limits) = &settings.transactions {
            configuration["sourceTransactions"] = serde_json::json!({
                "maxChanges": limits.max_changes.get(),
                "maxBytes": limits.max_bytes.get(),
                "maxDurationMs": limits.max_duration_ms.get(),
            });
        }
        let mut query = factory.create_component_with_processing_owner(
            definition.id.clone(),
            configuration,
            drasi_plugin_sdk::Scope {
                instance_id: settings.instance.clone(),
                graph_id: definition.graph_id.clone(),
                generation: 1,
            },
            provider.clone(),
            settings.progress.clone(),
        )?;
        if let Some(bootstrap) = &settings.bootstrap {
            query.bind_bootstrap_provider(std::sync::Arc::new(
                drasi_host_sdk::computation::PluginBootstrapResource(bootstrap.clone()),
            ))?;
        }
        Ok(query)
    }

    fn reconfigure(mut self, change: impl FnOnce(&mut LiveQuerySettings)) -> Result<Self> {
        anyhow::ensure!(!self.initialized, "configure the query before it is used");
        change(&mut self.settings);
        self.proxy = None;
        match Self::construct(&self.settings, &self.provider) {
            Ok(proxy) => {
                self.proxy = Some(proxy);
                self.rejected = None;
            }
            Err(error) => self.rejected = Some(error),
        }
        Ok(self)
    }

    pub(crate) fn configured(
        self,
        recovery: drasi_lib::computation::v1::QueryRecoveryPolicy,
        transactions: Option<SourceTransactionLimits>,
    ) -> Result<Self> {
        self.reconfigure(|settings| {
            settings.recovery = recovery;
            settings.transactions = transactions;
        })
    }

    pub(crate) fn with_source_progress(
        self,
        progress: std::sync::Arc<drasi_lib::computation::v1::QuerySourceProgress>,
    ) -> Result<Self> {
        self.reconfigure(|settings| settings.progress = Some(progress))
    }

    /// Bind the query's bootstrap provider. As with the former in-process
    /// query, a provider the query rejects fails its start.
    pub(crate) fn with_bootstrap(
        mut self,
        bootstrap: std::sync::Arc<dyn drasi_lib::computation::v1::ComputationBootstrapProvider>,
    ) -> Self {
        let mut settings = self.settings.clone();
        settings.bootstrap = Some(bootstrap);
        self.proxy = None;
        match Self::construct(&settings, &self.provider) {
            Ok(proxy) => {
                self.settings = settings;
                self.proxy = Some(proxy);
                self.rejected = None;
            }
            Err(error) => {
                self.proxy = Self::construct(&self.settings, &self.provider).ok();
                self.rejected = Some(error);
            }
        }
        self
    }

    /// Bootstrap through the graph: the paired provider on the source's
    /// bootstrap input serves this query, which can then also catch up.
    pub(crate) fn with_graph_bootstrap(self) -> Result<Self> {
        self.reconfigure(|settings| settings.graph_bootstrap = true)
    }

    pub(crate) fn with_recovery_scope(self, instance: &str) -> Result<Self> {
        self.reconfigure(|settings| settings.instance = instance.into())
    }

    /// The plugin component for a graph, which initializes and starts it.
    pub(crate) fn into_component(self) -> drasi_host_sdk::computation::PluginComponentProxy {
        self.proxy.expect("configured query")
    }

    pub(crate) async fn start(
        &mut self,
        context: &drasi_lib::computation::v1::StartContext,
    ) -> Result<()> {
        use drasi_lib::computation::v1::ComputationComponent;
        if let Some(error) = self.rejected.take() {
            return Err(error);
        }
        if !self.initialized {
            std::ops::DerefMut::deref_mut(self)
                .initialize(&drasi_lib::computation::v1::InitializeContext::new(
                    lifecycle_ctx::scope(),
                ))
                .await?;
            self.initialized = true;
        }
        std::ops::DerefMut::deref_mut(self).start(context).await
    }

    /// Stop the query; a query that never initialized has nothing to stop.
    pub(crate) async fn stop(
        &mut self,
        context: &drasi_lib::computation::v1::StopContext,
    ) -> Result<()> {
        use drasi_lib::computation::v1::ComputationComponent;
        if !self.initialized {
            return Ok(());
        }
        std::ops::DerefMut::deref_mut(self).stop(context).await
    }

    /// The query's current results.
    pub(crate) fn results(&self) -> LiveResults {
        use drasi_lib::computation::v1::ComputationComponent;
        LiveResults(
            std::ops::Deref::deref(self)
                .query_api()
                .and_then(|api| api.recovery_reader())
                .expect("query recovery reader"),
        )
    }
}

impl std::ops::Deref for LiveQuery {
    type Target = drasi_host_sdk::computation::PluginComponentProxy;

    fn deref(&self) -> &Self::Target {
        self.proxy.as_ref().expect("configured query")
    }
}

impl std::ops::DerefMut for LiveQuery {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.proxy.as_mut().expect("configured query")
    }
}

/// A query's results, read through its recovery reader.
#[derive(Clone)]
pub(crate) struct LiveResults(std::sync::Arc<dyn drasi_contracts::QueryRecoveryReader>);

impl LiveResults {
    /// The committed results; empty before the query publishes. The read runs
    /// on its own thread so synchronous assertions can use it.
    pub(crate) fn snapshot(&self) -> Result<drasi_contracts::QueryResultSnapshot> {
        let reader = self.0.clone();
        let view = std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?
                        .block_on(reader.recovery_view(None))
                        .map_err(anyhow::Error::from)
                })
                .join()
                .map_err(|_| anyhow::anyhow!("query result read panicked"))?
        });
        match view {
            Ok(view) => Ok(view.snapshot),
            Err(error)
                if matches!(
                    error.downcast_ref::<drasi_contracts::OutputReadError>(),
                    Some(drasi_contracts::OutputReadError::NotReady(_))
                ) =>
            {
                Ok(drasi_contracts::QueryResultSnapshot {
                    projector: drasi_contracts::ResultNodeProjector::try_new("unpublished", None)?,
                    as_of_sequence: 0,
                    generation: 0,
                    rows: Default::default(),
                })
            }
            Err(error) => Err(error),
        }
    }
}

/// The query plugin's `QueryConfig` authoring factory.
pub(crate) fn plugin_query_factory(
) -> Result<std::sync::Arc<dyn drasi_lib::computation::v1::ComponentFactory>> {
    drasi_host_sdk::computation::PluginLibrary::from_definition(drasi_transformer_query::plugin()?)?
        .query_factory()
}

async fn query(
    path: &std::path::Path,
    progress: std::sync::Arc<drasi_lib::computation::v1::QuerySourceProgress>,
) -> Result<LiveQuery> {
    query_with_recovery(
        path,
        progress,
        drasi_lib::computation::v1::QueryRecoveryPolicy::Strict,
    )
    .await
}

async fn query_with_recovery(
    path: &std::path::Path,
    progress: std::sync::Arc<drasi_lib::computation::v1::QuerySourceProgress>,
    recovery: drasi_lib::computation::v1::QueryRecoveryPolicy,
) -> Result<LiveQuery> {
    use drasi_index_rocksdb::{
        computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
    };
    use drasi_lib::computation::v1::*;
    LiveQuery::new(
        ContinuousQueryDefinition {
            graph_id: "plugin-mysql".into(),
            id: ComponentId::try_new("b0e6fdc2-2ec6-5c2c-ad55-b7f65a302c81")?,
            query: "MATCH (n:items) RETURN n.id AS id, n.value AS value".into(),
            language: ComputationQueryLanguage::Cypher,
            output_stream: StreamId::try_new("results")?,
            outbox_capacity: NonZeroUsize::new(20).unwrap(),
        },
        std::sync::Arc::new(RocksDbComputationProvider::new(
            path,
            RocksIndexOptions::new(
                false,
                false,
                RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
            ),
        )),
    )?
    .configured(
        recovery,
        Some(config(3306, MySqlOutput::Transactions).transactions),
    )?
    .with_source_progress(progress)
}

fn source(
    settings: MySqlConfig,
    progress: std::sync::Arc<drasi_lib::computation::v1::QuerySourceProgress>,
) -> Result<MySqlSource> {
    MySqlSource::new(
        ComponentId::try_new("93512f85-f44f-5305-95b6-2da879375a03")?,
        StreamId::try_new("changes")?,
        settings,
        Some(progress),
    )
}

async fn next(source: &mut MySqlSource) -> Result<drasi_lib::computation::v1::OutputEnvelope> {
    tokio::time::timeout(Duration::from_secs(5), source.next())
        .await??
        .context("source exhausted")
}

async fn apply(
    query: &mut LiveQuery,
    output: drasi_lib::computation::v1::OutputEnvelope,
) -> Result<Vec<drasi_lib::computation::v1::OutputEnvelope>> {
    use drasi_lib::computation::v1::*;
    let results = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: output.envelope,
        })
        .await?;
    query.delivery_completed(&results).await?;
    Ok(results)
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Docker"]
async fn transactions_replay_only_after_actual_query_commit_and_fail_on_purged_history(
) -> Result<()> {
    use drasi_lib::computation::v1::*;
    for retention in [MySqlRetention::Server, MySqlRetention::UntilProcessed] {
        let mut database = Database::new(retention).await?;
        let path = tempfile::tempdir()?;
        let owner = progress()?;
        let mut query = query(path.path(), owner.clone()).await?;
        query.start(&lifecycle_ctx::start()).await?;
        let mut first = source(database.settings.clone(), owner.clone())?;
        let contract = if retention == MySqlRetention::UntilProcessed {
            ComponentRecovery::admitted(
                drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART,
            )
            .replay_until(owner.component_id().clone())
        } else {
            ComponentRecovery::default()
        };
        assert_eq!(first.recovery_contract(), contract);
        first.start(&lifecycle_ctx::start()).await?;
        database.admin.execute("BEGIN").await?;
        database
            .admin
            .execute("INSERT INTO items VALUES (1, 'first')")
            .await?;
        database
            .admin
            .execute("UPDATE items SET value='final' WHERE id=1")
            .await?;
        database
            .admin
            .execute("INSERT INTO items VALUES (2, 'temporary')")
            .await?;
        database
            .admin
            .execute("DELETE FROM items WHERE id=2")
            .await?;
        database.admin.execute("COMMIT").await?;
        let uncommitted = next(&mut first).await?;
        let original =
            SourceTransactionCodec::decode(&uncommitted.envelope, database.settings.transactions)?;
        let original_position = original.position().to_vec();
        assert!(owner.snapshot().checkpoints.is_empty());
        first.stop(&lifecycle_ctx::stop()).await?;
        first.start(&lifecycle_ctx::start()).await?;
        let replayed = next(&mut first).await?;
        assert_eq!(
            SourceTransactionCodec::decode(&replayed.envelope, database.settings.transactions)?
                .position(),
            original_position
        );
        let results = apply(&mut query, replayed).await?;
        let [ChangeOperation::Added { after, .. }] = results[0].envelope.changes().operations()
        else {
            anyhow::bail!("partial transaction visibility");
        };
        let row = QueryChangeCodec::decode_row(after)?;
        assert_eq!(
            QueryChangeCodec::row_values_to_json(&row.values),
            serde_json::json!({"id":1,"value":"final"})
        );
        assert!(!owner.snapshot().checkpoints.is_empty());
        first.stop(&lifecycle_ctx::stop()).await?;
        query.stop(&lifecycle_ctx::stop()).await?;
        drop(first);
        drop(query);
        database
            .admin
            .execute("INSERT INTO items VALUES (3, 'offline')")
            .await?;
        let owner = progress()?;
        let mut restored = self::query(path.path(), owner.clone()).await?;
        restored.start(&lifecycle_ctx::start()).await?;
        let mut second = source(database.settings.clone(), owner.clone())?;
        second.start(&lifecycle_ctx::start()).await?;
        let offline = next(&mut second).await?;
        let changes =
            SourceTransactionCodec::decode(&offline.envelope, database.settings.transactions)?
                .into_changes();
        assert_eq!(changes.len(), 1, "committed anchor must not be republished");
        apply(&mut restored, offline).await?;
        assert_eq!(restored.results().snapshot()?.rows.len(), 2);
        second.stop(&lifecycle_ctx::stop()).await?;
        database.admin.execute("FLUSH BINARY LOGS").await?;
        let logs = database.admin.query("SHOW BINARY LOGS").await?;
        let latest = catalog::field(logs.values.last().context("latest binlog")?, 0)?;
        database
            .admin
            .execute(&format!("PURGE BINARY LOGS TO '{latest}'"))
            .await?;
        let error = second
            .start(&lifecycle_ctx::start())
            .await
            .expect_err("purged replay anchor");
        assert!(
            matches!(
                error.downcast_ref::<drasi_mysql_common::replication::source::SourceError>(),
                Some(
                    drasi_mysql_common::replication::source::SourceError::PositionUnavailable { .. }
                )
            ),
            "{error:#}"
        );
        second.stop(&lifecycle_ctx::stop()).await?;
        restored.stop(&lifecycle_ctx::stop()).await?;
        database.admin.close().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Docker"]
async fn oversized_transactions_never_publish_a_prefix_and_retry_after_limit_increase() -> Result<()>
{
    let mut database = Database::new(MySqlRetention::Server).await?;
    let path = tempfile::tempdir()?;
    let owner = progress()?;
    let mut query = query(path.path(), owner.clone()).await?;
    query.start(&lifecycle_ctx::start()).await?;
    let mut settings = database.settings.clone();
    settings.transactions.max_changes = NonZeroUsize::new(1).unwrap();
    let mut limited = source(settings, owner.clone())?;
    limited.start(&lifecycle_ctx::start()).await?;
    database
        .admin
        .execute("INSERT INTO items VALUES (1, 'one'), (2, 'two')")
        .await?;
    let error = next(&mut limited).await.expect_err("oversized transaction");
    assert!(
        error
            .downcast_ref::<drasi_lib::computation::v1::SourceTransactionError>()
            .is_some(),
        "{error:#}"
    );
    assert!(owner.snapshot().checkpoints.is_empty());
    assert!(query.results().snapshot()?.rows.is_empty());
    limited.stop(&lifecycle_ctx::stop()).await?;
    let mut retry = source(database.settings, owner.clone())?;
    retry.start(&lifecycle_ctx::start()).await?;
    apply(&mut query, next(&mut retry).await?).await?;
    assert_eq!(query.results().snapshot()?.rows.len(), 2);
    retry.stop(&lifecycle_ctx::stop()).await?;
    query.stop(&lifecycle_ctx::stop()).await?;
    database.admin.close().await?;
    Ok(())
}

/// Factory-created sources, started from a snapshot or a position, deliver
/// whole transactions to a durable query that subscribes through their
/// paired provider node. A direct source has no coordinator to catch that
/// query up when it returns, so the graph refuses the query at bind.
#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Docker"]
async fn factory_and_direct_sources_deliver_transactions_through_graph_pipes() -> Result<()> {
    use drasi_lib::computation::v1::*;
    use std::sync::Arc;
    for (factory_created, initialize) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let source_id = ComponentId::try_new("93512f85-f44f-5305-95b6-2da879375a03")?;
        let mut database = Database::new(MySqlRetention::UntilProcessed).await?;
        if factory_created && initialize {
            database
                .admin
                .execute("CREATE USER 'snapshot_reader'@'%' IDENTIFIED BY 'snapshot-test'")
                .await?;
            database
                .admin
                .execute("GRANT SELECT ON test.* TO 'snapshot_reader'@'%'")
                .await?;
            database.admin.execute("GRANT REPLICATION SLAVE, REPLICATION CLIENT, RELOAD ON *.* TO 'snapshot_reader'@'%'").await?;
            database.settings.connection.user = "snapshot_reader".into();
            database.settings.connection.password = "snapshot-test".into();
        }
        let path = tempfile::tempdir()?;
        let owner = progress()?;
        if initialize {
            database.settings.start = MySqlStartPosition::Snapshot {
                lock_timeout_ms: NonZeroU64::new(2000).unwrap(),
            };
        }
        // A direct source validates the in-process snapshot it is given; a
        // factory-created source's query bootstraps through the graph from
        // the shipped paired provider on the source's bootstrap input, which
        // the source's declared coordinator opens, so it can also catch up.
        // A source started from a position gives its new query no snapshot.
        let snapshot = if initialize && !factory_created {
            Some(Arc::new(MySqlSnapshot::new(
                source_id.clone(),
                StreamId::try_new("changes")?,
                database.settings.clone(),
                owner.clone(),
            )?))
        } else {
            None
        };
        let bootstrap = snapshot
            .clone()
            .map(|snapshot| snapshot as Arc<dyn ComputationBootstrapProvider>);
        let mut query = query(path.path(), owner.clone()).await?;
        if let Some(bootstrap) = &bootstrap {
            query = query.with_bootstrap(bootstrap.clone());
        }
        if factory_created {
            query = query.with_graph_bootstrap()?;
        }
        let (sink, mut received) = drasi_lib::application::ApplicationReaction::channel(
            drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000065")
                .expect("fixture UUID"),
            QueryChangeCodec::schema().descriptor().clone(),
            NonZeroUsize::new(1).unwrap(),
        )?;
        let query_id = query.descriptor().id().clone();
        let sink_id = sink.descriptor().id().clone();
        let endpoint = |component: &ComponentId, port: &str| {
            Endpoint::new(component.clone(), PortId::try_new(port).unwrap())
        };
        let graph = ComputationGraph::builder("plugin-mysql")
            .transformer(
                drasi_lib::computation::v1::ComponentName::try_new("fixture-transformer-1")
                    .expect("fixture component name"),
                Box::new(query.into_component()),
            )
            .sink(
                drasi_lib::computation::v1::ComponentName::try_new("fixture-sink-1")
                    .expect("fixture component name"),
                Box::new(sink),
            );
        let graph = if factory_created {
            let factory = plugin::source_factory(drasi_source_mysql::MYSQL_TRANSACTIONS)?;
            let resource = ResourceId::try_new("progress")?;
            let settings = ResourceId::try_new("settings")?;
            let mut spec =
                plugin::specification(&factory, source_id.clone(), &database.settings, "changes")?;
            let secrets = || {
                ResourceHandle::new(
                    ResourceRole::SecretStore,
                    Arc::new(ConfigurationResolverResource(plugin::Secrets::of(
                        &database.settings,
                    ))),
                )
            };
            let declare = |graph: ComputationGraphBuilder| {
                graph.declare_resource(ResourceSpecification {
                    id: settings.clone(),
                    role: ResourceRole::SecretStore,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from("settings"),
                })
            };
            // The source keeps its own port view, so it needs no subscriber's
            // progress; replay bound to a volatile view store is refused in
            // `binding::replay_bound_to_volatile_progress_is_refused_at_binding`.
            // An output port that is not the factory's declared format is
            // refused by the factory.
            let mut invalid = spec.clone();
            let schema = GraphChangeCodec::schema();
            invalid.descriptor = ComponentDescriptor::try_new(
                source_id.clone(),
                vec![PortDescriptor::new(
                    PortId::try_new("out")?,
                    PortDirection::Output,
                    SchemaDescriptor::try_new(
                        SchemaId::try_new("not-graph-change")?,
                        schema.descriptor().version(),
                        schema.descriptor().encoding(),
                        schema.descriptor().definition().clone(),
                    )?,
                    PipeRequirements::default(),
                )],
            )?;
            assert!(ComponentFactory::validate(factory.as_ref(), &invalid).is_err());
            let graph = declare(graph)?
                .provide_resource(settings, secrets())?
                .declare_resource(ResourceSpecification {
                    id: resource.clone(),
                    role: ResourceRole::Checkpoint,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from("progress"),
                })?
                .provide_resource(
                    resource,
                    // The query's RocksDB indexes keep its progress durable.
                    ResourceHandle::new(
                        ResourceRole::Checkpoint,
                        Arc::new(QuerySourceProgressResource(owner.clone())),
                    )
                    .with_capabilities(ResourceCapabilities::DURABLE),
                )?;
            let graph = graph.component(
                drasi_lib::computation::v1::ComponentName::try_new("fixture-component-1")
                    .expect("fixture component name"),
                spec,
                factory,
            );
            {
                let provider_id = ComponentId::try_new("5f0a3c1e-8d2b-5c47-9e61-2a7b4d8c0f13")?;
                let node = Arc::new(
                    drasi_host_sdk::computation::PluginBootstrapNodeFactory::new(
                        plugin::bootstrap_factory(drasi_bootstrap_mysql::MYSQL_BOOTSTRAP)?,
                    ),
                );
                let provider =
                    node.specification_from_config(provider_id.clone(), serde_json::json!({}))?;
                graph
                    .component(
                        drasi_lib::computation::v1::ComponentName::try_new("fixture-provider-1")
                            .expect("fixture component name"),
                        provider,
                        node,
                    )
                    .connect(
                        EdgeDefinition::new(
                            endpoint(&provider_id, "snapshot"),
                            endpoint(&source_id, "bootstrap"),
                        ),
                        Box::new(BoundedPipeConfig { capacity: 1 }),
                    )
            }
        } else {
            let source = if let Some(snapshot) = snapshot {
                MySqlSource::with_snapshot(
                    source_id.clone(),
                    StreamId::try_new("changes")?,
                    database.settings.clone(),
                    owner,
                    snapshot,
                )?
            } else {
                source(database.settings.clone(), owner)?
            }
            .with_port_view()?;
            graph.source(
                drasi_lib::computation::v1::ComponentName::try_new("fixture-source-1")
                    .expect("fixture component name"),
                Box::new(source),
            )
        };
        let mut graph = graph
            .bind_stream(endpoint(&source_id, "out"), StreamId::try_new("changes")?)
            .bind_stream(endpoint(&query_id, "out"), StreamId::try_new("results")?)
            .connect(
                EdgeDefinition::new(endpoint(&source_id, "out"), endpoint(&query_id, "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .connect(
                EdgeDefinition::new(endpoint(&query_id, "out"), endpoint(&sink_id, "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            )
            .build()?;
        let run = graph.run()?;
        let control = run.control();
        let (run_result, result) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(run, async {
                let result = async {
                    let report = control
                        .start_components(GraphRevision(1), GraphSelection::All)
                        .await?;
                    let failures = control
                        .observed()
                        .components
                        .iter()
                        .filter_map(|(id, node)| {
                            node.failure.clone().map(|failure| (id.clone(), failure))
                        })
                        .collect::<Vec<_>>();
                    if !factory_created {
                        let [(refused, failure)] = failures.as_slice() else {
                            anyhow::bail!("only the query is refused: {failures:?}");
                        };
                        anyhow::ensure!(
                            *refused == query_id
                                && matches!(
                                    failure.cause.underlying(),
                                    GraphError::Incompatible {
                                        source:
                                            drasi_contracts::Incompatibility::CatchUpUnavailable,
                                        ..
                                    }
                                ),
                            "the direct source's durable query is refused at bind: {failures:?}"
                        );
                        return Ok(());
                    }
                    anyhow::ensure!(
                        report.summary == OperationSummary::Completed,
                        "MySQL graph startup: {report:?}: {failures:?}"
                    );
                    database.admin.execute("BEGIN").await?;
                    database
                        .admin
                        .execute("INSERT INTO items VALUES (1, 'first')")
                        .await?;
                    database
                        .admin
                        .execute("UPDATE items SET value='last' WHERE id=1")
                        .await?;
                    database.admin.execute("COMMIT").await?;
                    let output = received.recv().await.context("sink closed")?;
                    let [ChangeOperation::Added { after, .. }] =
                        output.envelope.changes().operations()
                    else {
                        anyhow::bail!("partial MySQL transaction");
                    };
                    let row = QueryChangeCodec::decode_row(after)?;
                    assert_eq!(
                        QueryChangeCodec::row_values_to_json(&row.values),
                        serde_json::json!({"id":1,"value":"last"})
                    );
                    let report = control
                        .stop_components(GraphRevision(1), GraphSelection::All)
                        .await?;
                    anyhow::ensure!(
                        report.summary == OperationSummary::Completed,
                        "MySQL graph stop: {report:?}"
                    );
                    anyhow::Result::<()>::Ok(())
                }
                .await;
                control.cancel();
                result
            })
        })
        .await?;
        result?;
        assert!(matches!(run_result, Err(GraphError::Cancelled)));
        graph.shutdown().await?;
        database.admin.close().await?;
    }
    Ok(())
}
