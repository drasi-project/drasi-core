// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source and paired bootstrap conformance kits against a live MySQL
//! server, with the Host services each factory declares bound (its progress
//! view, activation credentials and, for the paired kit, its bootstrap
//! coordinator). The graph-level suites, which build DrasiLib graphs from
//! this plugin, live with the Host SDK.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_mysql_common::capture::{
    catalog, connection::Connection, coordination, MySqlConnectionConfig, ServerVerification,
    TlsMode,
};
use drasi_plugin_sdk::testing::{
    Offer, PairedBootstrapConformance, SnapshotExpectation, SourceConformance, SourceProbe,
    TestHost,
};
use drasi_plugin_sdk::{Credentials, PairedBootstrapFactory};
use drasi_source_mysql::{MySqlChangesFactory, MySqlTransactionsFactory};
use serde_json::{json, Value};
use shared_tests::databases::{mysql, DatabaseContainer, MySqlVersion, MYSQL_PASSWORD};
use std::num::{NonZeroU32, NonZeroU64};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;

/// The fixture source recorded in container attribution.
const FIXTURE_SOURCE: &str = "components/sources/mysql/tests/conformance.rs";
const SOURCE_ID: &str = "0b1e5a77-2f3c-4d8e-9a61-7c4d2e1f0a93";
/// Rows in `items` before any probe offers one.
const SEEDED: usize = 2;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BYTES: usize = 1 << 20;

struct Database {
    container: DatabaseContainer,
    admin: Mutex<Connection>,
    next: AtomicI32,
    /// The binary log position after the seeded rows.
    position: (String, u64),
}

impl Database {
    async fn start() -> Result<Self> {
        let container = mysql(MySqlVersion::V8_4)
            .with_args([
                "--log-bin=mysql-bin",
                "--binlog-format=ROW",
                "--binlog-row-image=FULL",
                "--binlog-row-metadata=FULL",
                "--server-id=1",
            ])
            .start(FIXTURE_SOURCE)
            .await?;
        let settings = MySqlConnectionConfig {
            host: "127.0.0.1".into(),
            port: container.port(),
            database: "test".into(),
            user: "root".into(),
            password: MYSQL_PASSWORD.into(),
            ssl_mode: TlsMode::Disable,
            tls_verify: ServerVerification::Full,
            tls_ca_pem: None,
            tls_client_cert_pem: None,
            tls_client_key_pem: None,
            server_id: NonZeroU32::new(874).context("server ID")?,
            heartbeat_interval_ms: NonZeroU64::new(100).context("heartbeat")?,
        };
        let mut admin = Connection::connect(&settings, MAX_BYTES, IO_TIMEOUT).await?;
        admin
            .execute("CREATE TABLE items (id INT PRIMARY KEY, value VARCHAR(80) NOT NULL)")
            .await?;
        admin
            .execute("INSERT INTO items VALUES (1, 'first'), (2, 'second')")
            .await?;
        let status = admin.query("SHOW BINARY LOG STATUS").await?;
        let row = status.values.first().context("binary log status")?;
        let position = (
            catalog::field(row, 0)?.to_owned(),
            catalog::field(row, 1)?.parse()?,
        );
        Ok(Self {
            container,
            admin: Mutex::new(admin),
            next: AtomicI32::new(100),
            position,
        })
    }

    fn configuration(&self, extra: Value) -> Value {
        let mut value = json!({
            "stream": "changes",
            "host": "127.0.0.1",
            "port": self.container.port(),
            "database": "test",
            "user": "root",
            "password": MYSQL_PASSWORD,
            "sslMode": "disable",
            "tables": ["items"],
            "ioTimeoutMs": 5000,
            "heartbeatIntervalMs": 100,
            "reconnectBudgetMs": 1000,
        });
        for (key, field) in extra.as_object().expect("extra settings") {
            value[key] = field.clone();
        }
        value
    }

    async fn stop(self) -> Result<()> {
        drop(self.admin);
        self.container.remove().await
    }
}

/// Offers a row by inserting it: the binary log keeps it while the source
/// is paused or stopped.
#[async_trait]
impl SourceProbe for Database {
    async fn offer(&self, _configuration: &Value) -> Result<Offer> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.admin
            .lock()
            .await
            .execute(&format!("INSERT INTO items VALUES ({id}, 'offered')"))
            .await
            .context("insert an offered row")?;
        Ok(Offer::Accepted)
    }
}

/// The Host's activation credentials: the server's own login.
fn host() -> TestHost {
    TestHost::default().with_credentials(Credentials::UsernamePassword {
        username: "root".into(),
        password: MYSQL_PASSWORD.into(),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible MySQL container runtime"]
async fn mysql_passes_the_source_and_paired_kits() -> Result<()> {
    let database = Database::start().await?;
    let result = conformance(&database).await;
    database.stop().await?;
    result
}

async fn conformance(database: &Database) -> Result<()> {
    let paired = PairedBootstrapFactory::new(
        "drasi.bootstrap-provider/mysql-coordinated",
        coordination::protocol(coordination::PROTOCOL_MYSQL_COORDINATED_TRANSACTIONS),
    );
    let coordinated = database.configuration(json!({"startFrom": "snapshot"}));
    let pairing = PairedBootstrapConformance::new(&paired, &MySqlTransactionsFactory, SOURCE_ID)?;
    pairing
        .session(
            &coordinated,
            &[SnapshotExpectation {
                labels: None,
                records: SEEDED,
            }],
        )
        .await?;
    pairing.handover(&coordinated, database).await?;

    // The whole-transaction kind resumes from its progress, so a row written
    // while it is paused or stopped reaches it after Resume or the restart.
    let (file, position) = &database.position;
    let tracked = database.configuration(json!({
        "startFrom": "position", "startBinlogFile": file, "startBinlogPosition": position,
    }));
    let suite = SourceConformance::new(&MySqlTransactionsFactory, SOURCE_ID)?.with_host(host());
    suite.lifecycle(tracked.clone(), database).await?;
    suite.cancelled_start(tracked.clone(), database).await?;
    suite.dispose_matrix(tracked.clone()).await?;
    suite.erase(tracked).await?;

    // An untracked kind starts again at `startFrom` at every Start, so a row
    // written while it is stopped is not read and `lifecycle` does not
    // apply to it.
    let base = database.configuration(json!({}));
    let suite = SourceConformance::new(&MySqlChangesFactory, SOURCE_ID)?.with_host(host());
    suite.cancelled_start(base.clone(), database).await?;
    suite.dispose_matrix(base.clone()).await?;
    suite.erase(base.clone()).await?;
    // `dispose_after_failed_initialize` does not apply: `initialize` opens
    // nothing, and every connection is made at Start.
    let mut retried = base.clone();
    retried["reconnectBudgetMs"] = json!(2000);
    suite.apply(base.clone(), retried, database).await?;
    let mut slower = base.clone();
    slower["ioTimeoutMs"] = json!(6000);
    suite.apply(base, slower, database).await
}
