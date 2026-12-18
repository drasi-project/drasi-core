// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The standalone kit's snapshot scenarios against a MySQL container
//! (Podman): `cargo test -p drasi-bootstrap-provider-mysql --test container
//! -- --ignored`.

use anyhow::{ensure, Result};
use drasi_bootstrap_provider_mysql::MySqlSnapshotFactory;
use drasi_plugin_sdk::contracts::BootstrapLabels;
use drasi_plugin_sdk::testing::{BootstrapConformance, SnapshotExpectation};
use serde_json::json;
use shared_tests::databases::{mysql, MySqlVersion, MYSQL_DATABASE, MYSQL_PASSWORD};
use std::time::Duration;

const SEED: &str = "CREATE TABLE items(id INT PRIMARY KEY, name VARCHAR(16) NOT NULL);
    INSERT INTO items VALUES (1, 'a'), (2, 'b');
    CREATE TABLE others(id INT PRIMARY KEY);
    INSERT INTO others VALUES (1);";

async fn conformance() -> Result<()> {
    let server = mysql(MySqlVersion::V8_4)
        .start("components/bootstrap-providers/mysql/tests/container.rs")
        .await?;
    let password = format!("-p{MYSQL_PASSWORD}");
    // The server may still be finishing its start when it first accepts TCP.
    let mut attempts = 0;
    loop {
        let seeded = tokio::process::Command::new("podman")
            .args([
                "exec",
                server.id(),
                "mysql",
                "-uroot",
                &password,
                MYSQL_DATABASE,
                "-e",
                SEED,
            ])
            .output()
            .await?;
        if seeded.status.success() {
            break;
        }
        attempts += 1;
        ensure!(
            attempts < 60,
            "seeding failed: {}",
            String::from_utf8_lossy(&seeded.stderr)
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let configuration = json!({
        "host": "127.0.0.1", "port": server.port(), "database": MYSQL_DATABASE,
        "user": "root", "password": MYSQL_PASSWORD, "sslMode": "disable",
        "tables": ["items", "others"]
    });
    let suite = BootstrapConformance::new(&MySqlSnapshotFactory)?;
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
