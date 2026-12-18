// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The source and paired bootstrap conformance kits against a live
//! PostgreSQL server, with the Host services each factory declares bound
//! (its progress view, activation credentials and, for the paired kit, its
//! bootstrap coordinator). The graph-level suites, which build DrasiLib
//! graphs from this plugin, live with the Host SDK.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::testing::{
    Offer, PairedBootstrapConformance, SnapshotExpectation, SourceConformance, SourceProbe,
    TestHost,
};
use drasi_plugin_sdk::{Credentials, Factory, PairedBootstrapFactory};
use drasi_postgres_common::capture::coordination;
use drasi_source_postgres::{PostgresChangesFactory, PostgresTransactionsFactory};
use serde_json::{json, Value};
use shared_tests::databases::{postgres, DatabaseContainer, POSTGRES_PASSWORD};
use std::sync::atomic::{AtomicI32, Ordering};
use tokio_postgres::{Client, NoTls};

/// The fixture source recorded in container attribution.
const FIXTURE_SOURCE: &str = "components/sources/postgres/tests/conformance.rs";
const SOURCE_ID: &str = "4f7e21a0-6c55-4d1e-9a3b-5d0c1f2e3a41";
/// Rows in `person` before any probe offers one.
const SEEDED: usize = 2;

struct Database {
    container: DatabaseContainer,
    client: Client,
    host: String,
    next: AtomicI32,
}

impl Database {
    async fn start() -> Result<Self> {
        let container = postgres()
            .with_args(["-c", "wal_level=logical", "-c", "wal_sender_timeout=1500"])
            .start(FIXTURE_SOURCE)
            .await?;
        let host = container.container().get_host().await?.to_string();
        let mut settings = tokio_postgres::Config::new();
        settings
            .host(&host)
            .port(container.port())
            .user("postgres")
            .password(POSTGRES_PASSWORD)
            .dbname("postgres");
        let (client, connection) = settings.connect(NoTls).await?;
        tokio::spawn(connection);
        client
            .batch_execute(
                "CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
                 CREATE PUBLICATION conformance FOR TABLE person
                     WITH (publish = 'insert, update, delete');
                 INSERT INTO person VALUES (1, 'first'), (2, 'second');",
            )
            .await?;
        Ok(Self {
            container,
            client,
            host,
            next: AtomicI32::new(100),
        })
    }

    fn configuration(&self, extra: Value) -> Value {
        let mut value = json!({
            "stream": "changes",
            "host": self.host,
            "port": self.container.port(),
            "database": "postgres",
            "user": "postgres",
            "password": POSTGRES_PASSWORD,
            "sslMode": "disable",
            "publication": "conformance",
            "tables": ["person"],
            "ioTimeoutMs": 5000,
            "feedbackIntervalMs": 100,
            "reconnectBudgetMs": 1000,
        });
        for (key, field) in extra.as_object().expect("extra settings") {
            value[key] = field.clone();
        }
        value
    }

    async fn stop(self) -> Result<()> {
        drop(self.client);
        self.container.remove().await
    }
}

/// Offers a row by inserting it: the publication keeps it while the source
/// is paused or stopped, and the source reads it after Resume or the
/// restart.
#[async_trait]
impl SourceProbe for Database {
    async fn offer(&self, _configuration: &Value) -> Result<Offer> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.client
            .execute("INSERT INTO person VALUES ($1, 'offered')", &[&id])
            .await
            .context("insert an offered row")?;
        Ok(Offer::Accepted)
    }
}

/// The Host's activation credentials: the server's own login.
fn host() -> TestHost {
    TestHost::default().with_credentials(Credentials::UsernamePassword {
        username: "postgres".into(),
        password: POSTGRES_PASSWORD.into(),
    })
}

/// The source kit on `factory` for `base`, then on `paired` with its
/// coordinated configuration: the coordinated session reads the seeded
/// rows, and the handed-over source streams what follows.
async fn conformance(
    database: &Database,
    factory: &dyn Factory,
    paired: PairedBootstrapFactory,
    base: Value,
    coordinated: Value,
) -> Result<()> {
    let pairing = PairedBootstrapConformance::new(&paired, factory, SOURCE_ID)?;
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

    let suite = SourceConformance::new(factory, SOURCE_ID)?.with_host(host());
    suite.lifecycle(base.clone(), database).await?;
    suite.cancelled_start(base.clone(), database).await?;
    suite.dispose_matrix(base.clone()).await?;
    suite.erase(base.clone()).await?;
    // `dispose_after_failed_initialize` does not apply: `initialize` opens
    // nothing, and every connection is made at Start.
    let mut retried = base.clone();
    retried["reconnectBudgetMs"] = json!(2000);
    suite.apply(base.clone(), retried, database).await?;
    let mut moved = base.clone();
    moved["ioTimeoutMs"] = json!(6000);
    suite.apply(base, moved, database).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_changes_pass_the_source_and_paired_kits() -> Result<()> {
    let database = Database::start().await?;
    let result = conformance(
        &database,
        &PostgresChangesFactory,
        PairedBootstrapFactory::new(
            "drasi.bootstrap-provider/postgres-coordinated-changes",
            coordination::protocol(coordination::PROTOCOL_POSTGRES_COORDINATED_CHANGES),
        ),
        database.configuration(json!({})),
        database.configuration(json!({"coordinatedSnapshot": true, "persistent": true})),
    )
    .await;
    database.stop().await?;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker-compatible PostgreSQL container runtime"]
async fn postgres_transactions_pass_the_source_and_paired_kits() -> Result<()> {
    let database = Database::start().await?;
    let result = conformance(
        &database,
        &PostgresTransactionsFactory,
        PairedBootstrapFactory::new(
            "drasi.bootstrap-provider/postgres-coordinated",
            coordination::protocol(coordination::PROTOCOL_POSTGRES_COORDINATED_TRANSACTIONS),
        ),
        database.configuration(json!({})),
        database.configuration(json!({"coordinatedSnapshot": true})),
    )
    .await;
    database.stop().await?;
    result
}
