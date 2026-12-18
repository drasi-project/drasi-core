// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The standalone kit's snapshot scenarios against a PostgreSQL container
//! (Podman): `cargo test -p drasi-bootstrap-provider-postgres --test
//! container -- --ignored`.

use anyhow::{ensure, Result};
use drasi_bootstrap_provider_postgres::PostgresSnapshotFactory;
use drasi_plugin_sdk::contracts::BootstrapLabels;
use drasi_plugin_sdk::testing::{BootstrapConformance, SnapshotExpectation};
use serde_json::json;
use shared_tests::databases::{postgres, POSTGRES_PASSWORD};

async fn conformance() -> Result<()> {
    let server = postgres()
        .start("components/bootstrap-providers/postgres/tests/container.rs")
        .await?;
    let seeded = tokio::process::Command::new("podman")
        .args([
            "exec",
            server.id(),
            "psql",
            "-U",
            "postgres",
            "-v",
            "ON_ERROR_STOP=1",
            "-c",
        ])
        .arg(
            "CREATE TABLE items(id integer PRIMARY KEY, name text NOT NULL);
             INSERT INTO items VALUES (1, 'a'), (2, 'b');
             CREATE TABLE others(id integer PRIMARY KEY);
             INSERT INTO others VALUES (1);",
        )
        .output()
        .await?;
    ensure!(
        seeded.status.success(),
        "seeding failed: {}",
        String::from_utf8_lossy(&seeded.stderr)
    );
    let configuration = json!({
        "host": "127.0.0.1", "port": server.port(), "database": "postgres",
        "user": "postgres", "password": POSTGRES_PASSWORD, "sslMode": "disable",
        "tables": ["items", "others"]
    });
    let suite = BootstrapConformance::new(&PostgresSnapshotFactory)?;
    let labels = |nodes: &[&str]| BootstrapLabels::new(nodes.iter().copied(), [""; 0]);
    suite
        .snapshot(
            configuration.clone(),
            &[
                SnapshotExpectation {
                    labels: None,
                    records: 3,
                },
                SnapshotExpectation {
                    labels: Some(labels(&["items"])?),
                    records: 2,
                },
                SnapshotExpectation {
                    labels: Some(labels(&["absent"])?),
                    records: 0,
                },
            ],
        )
        .await?;
    suite.dropped_stream(configuration, 3).await?;
    server.remove().await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "needs Podman"]
async fn conformance_current_thread() -> Result<()> {
    conformance().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs Podman"]
async fn conformance_multi_thread() -> Result<()> {
    conformance().await
}
