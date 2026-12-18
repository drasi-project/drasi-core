// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The standalone kit's snapshot scenarios against a SQL Server container
//! (Podman; the image is amd64 and is emulated on other hosts):
//! `cargo test -p drasi-bootstrap-provider-mssql --test container --
//! --ignored`.

use anyhow::{ensure, Result};
use drasi_bootstrap_provider_mssql::MsSqlSnapshotFactory;
use drasi_plugin_sdk::contracts::BootstrapLabels;
use drasi_plugin_sdk::testing::{BootstrapConformance, SnapshotExpectation};
use serde_json::json;
use shared_tests::databases::mssql;
use std::time::Duration;

const PASSWORD: &str = "Drasi-Conformance-1";
const SQLCMD: &str = "/opt/mssql-tools18/bin/sqlcmd";

async fn sql(container: &str, query: &str) -> Result<std::process::Output> {
    Ok(tokio::process::Command::new("podman")
        .args([
            "exec",
            container,
            SQLCMD,
            "-S",
            "localhost",
            "-U",
            "sa",
            "-P",
            PASSWORD,
        ])
        .args(["-C", "-b", "-Q", query])
        .output()
        .await?)
}

async fn conformance() -> Result<()> {
    let server = mssql(PASSWORD)
        .start("components/bootstrap-providers/mssql/tests/container.rs")
        .await?;
    let mut attempts = 0;
    while !sql(server.id(), "SELECT 1").await?.status.success() {
        attempts += 1;
        ensure!(attempts < 240, "SQL Server did not accept logins");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let seeded = sql(
        server.id(),
        "CREATE DATABASE DrasiKit;
         ALTER DATABASE DrasiKit SET ALLOW_SNAPSHOT_ISOLATION ON;
         EXEC('USE DrasiKit;
           CREATE TABLE dbo.Items(Id INT PRIMARY KEY, Name NVARCHAR(16) NOT NULL);
           INSERT INTO dbo.Items VALUES (1, N''a''), (2, N''b'');
           CREATE TABLE dbo.Others(Id INT PRIMARY KEY);
           INSERT INTO dbo.Others VALUES (1);');",
    )
    .await?;
    ensure!(
        seeded.status.success(),
        "seeding failed: {}{}",
        String::from_utf8_lossy(&seeded.stdout),
        String::from_utf8_lossy(&seeded.stderr)
    );
    let configuration = json!({
        "host": "127.0.0.1", "port": server.port(), "database": "DrasiKit",
        "user": "sa", "password": PASSWORD, "trustServerCertificate": true,
        "tables": ["dbo.Items", "dbo.Others"]
    });
    let suite = BootstrapConformance::new(&MsSqlSnapshotFactory)?;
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
                    labels: Some(labels(&["Items"])?),
                    records: 2,
                },
                SnapshotExpectation {
                    labels: Some(labels(&["Absent"])?),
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
