// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Integration tests for MSSQL source using a real MSSQL container.

mod mssql_helpers;

use anyhow::{Context, Result};
use drasi_bootstrap_mssql::MsSqlBootstrapProvider;
use drasi_core::models::SourceChange;
use drasi_lib::channels::SourceEvent;
use drasi_lib::config::SourceSubscriptionSettings;
use drasi_lib::{ComponentStatus, DrasiLib, Source};
use drasi_source_mssql::{MsSqlSource, StartPosition};
use mssql_helpers::{execute_sql, setup_mssql, MssqlConfig};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio::time::sleep;

/// Extract the trailing integer primary key from an element id of the form
/// `table:pk` (e.g. `dbo.Products:42` → 42).
fn element_id_int(element_id: &str) -> Option<i64> {
    element_id.rsplit(':').next()?.parse::<i64>().ok()
}

const TEST_DB: &str = "DrasiTest";
const TEST_TABLE: &str = "dbo.Products";
const SOURCE_ID: &str = "mssql-source";
const SOURCE_UUID: &str = "00000000-0000-0000-0000-00000000032a";

fn component_id(uuid: &str) -> drasi_core::ComponentId {
    drasi_core::ComponentId::try_new(uuid).expect("fixture UUID")
}

fn component_name(name: &str) -> drasi_core::ComponentName {
    drasi_core::ComponentName::try_new(name).expect("fixture component name")
}

fn source_id() -> drasi_core::ComponentId {
    component_id(SOURCE_UUID)
}

async fn prepare_database(config: &MssqlConfig) -> Result<MssqlConfig> {
    let mut client = config.connect().await?;
    execute_sql(
        &mut client,
        &format!("IF DB_ID('{TEST_DB}') IS NULL CREATE DATABASE [{TEST_DB}]"),
    )
    .await?;
    execute_sql(
        &mut client,
        &format!("ALTER DATABASE [{TEST_DB}] SET ALLOW_SNAPSHOT_ISOLATION ON"),
    )
    .await?;
    drop(client);

    let mut db_config = config.clone();
    db_config.database = TEST_DB.to_string();
    let mut db_client = db_config.connect().await?;

    execute_sql(
        &mut db_client,
        "IF NOT EXISTS (SELECT 1 FROM sys.databases WHERE name = DB_NAME() AND is_cdc_enabled = 1)\n            EXEC sys.sp_cdc_enable_db;",
    )
    .await?;
    execute_sql(
        &mut db_client,
        "IF OBJECT_ID('dbo.Products', 'U') IS NOT NULL DROP TABLE dbo.Products;",
    )
    .await?;
    execute_sql(
        &mut db_client,
        "CREATE TABLE dbo.Products (\n            ProductId INT PRIMARY KEY,\n            Name NVARCHAR(100) NOT NULL,\n            Price DECIMAL(10,2) NOT NULL\n        );",
    )
    .await?;
    // Enabling CDC on the table creates a capture job via SQL Server Agent. The
    // Agent can still be starting up right after the container is ready, which
    // surfaces as transient error 14258 ("Cannot perform this operation while
    // SQLServerAgent is starting"). Retry until it succeeds.
    let enable_cdc_sql =
        "IF NOT EXISTS (SELECT 1 FROM sys.tables WHERE name = 'Products' AND is_tracked_by_cdc = 1)\n            EXEC sys.sp_cdc_enable_table @source_schema = 'dbo', @source_name = 'Products', @role_name = NULL;";
    let mut last_err = None;
    for _ in 0..30 {
        match execute_sql(&mut db_client, enable_cdc_sql).await {
            Ok(()) => {
                last_err = None;
                break;
            }
            Err(e) => {
                last_err = Some(e);
                sleep(Duration::from_secs(2)).await;
            }
        }
    }
    if let Some(e) = last_err {
        return Err(e).context("Failed to enable CDC on dbo.Products after retries");
    }

    // Wait for CDC to be fully initialized (max LSN must be available).
    // CDC capture job starts asynchronously and the first max LSN may not
    // be available immediately after sp_cdc_enable_table returns.
    let mut cdc_ready = false;
    for _ in 0..30 {
        let result = db_client
            .query("SELECT sys.fn_cdc_get_max_lsn() AS lsn", &[])
            .await?
            .into_first_result()
            .await?;
        if let Some(row) = result.first() {
            if row.try_get::<&[u8], _>(0).ok().flatten().is_some() {
                cdc_ready = true;
                break;
            }
        }
        sleep(Duration::from_secs(1)).await;
    }
    anyhow::ensure!(
        cdc_ready,
        "CDC max LSN never became available for dbo.Products; capture job failed to start"
    );

    Ok(db_config)
}

#[tokio::test]
#[ignore = "requires Docker: SQL Server container (x86_64 only)"]
#[cfg(not(target_arch = "aarch64"))]
async fn test_mssql_bootstrap_cdc_overlap_handover() -> Result<()> {
    let _logging = drasi_lib::init_default_subscriber().expect("initialize component logging");

    let result = tokio::time::timeout(Duration::from_secs(300), async {
        let mssql = setup_mssql()
            .await
            .context("Failed to start MSSQL container")?;
        let db_config = prepare_database(mssql.config())
            .await
            .context("Failed to prepare MSSQL database")?;

        // Seed rows BEFORE subscribing. They are part of the bootstrap snapshot
        // (taken inside a SNAPSHOT-isolation tx that captures the CDC max LSN as
        // the boundary) and must never be replayed by CDC after the boundary.
        const SEED_COUNT: i64 = 100;
        let mut client = db_config.connect().await?;
        for chunk_start in (1..=SEED_COUNT).step_by(50) {
            let chunk_end = (chunk_start + 49).min(SEED_COUNT);
            let mut sql = String::new();
            for id in chunk_start..=chunk_end {
                sql.push_str(&format!(
                    "INSERT INTO dbo.Products (ProductId, Name, Price) VALUES ({id}, 'Seed{id}', 1.00);\n"
                ));
            }
            execute_sql(&mut client, &sql).await?;
        }
        // Allow the CDC capture job to process the seed inserts so the captured
        // max LSN (the boundary) is past them.
        sleep(Duration::from_secs(5)).await;

        let bootstrap_provider = MsSqlBootstrapProvider::builder()
            .with_host(&db_config.host)
            .with_port(db_config.port)
            .with_database(&db_config.database)
            .with_user(&db_config.user)
            .with_password(&db_config.password)
            .with_tables(vec![TEST_TABLE.to_string()])
            .build()
            .context("Failed to build MSSQL bootstrap provider")?;

        let source = MsSqlSource::builder(source_id())
            .with_host(&db_config.host)
            .with_port(db_config.port)
            .with_database(&db_config.database)
            .with_user(&db_config.user)
            .with_password(&db_config.password)
            .with_table(TEST_TABLE)
            .with_poll_interval_ms(250)
            .with_start_position(StartPosition::Current)
            .with_trust_server_certificate(true)
            .with_bootstrap_provider(bootstrap_provider)
            .build()
            .context("Failed to build MSSQL source")?;

        source.start().await.context("Failed to start MSSQL source")?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            if source.status().await == ComponentStatus::Running {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        anyhow::ensure!(
            source.status().await == ComponentStatus::Running,
            "MSSQL source did not reach Running state"
        );

        // Subscribe directly to the source so we observe both the bootstrap
        // snapshot and the CDC stream deterministically (a reaction subscription
        // can miss bootstrap events delivered before it attaches).
        let settings = SourceSubscriptionSettings {
            source_id: source_id(),
            enable_bootstrap: true,
            query_id: component_id("00000000-0000-0000-0000-000000000330"),
            nodes: HashSet::from(["Products".to_string()]),
            relations: HashSet::new(),
            resume_from: None,
            resume_sequence: None,
            request_position_handle: true,
        };
        let response = source
            .subscribe(settings)
            .await
            .context("Failed to subscribe to MSSQL source")?;
        let mut bootstrap_rx = response
            .bootstrap_receiver
            .expect("bootstrap_receiver should be present when enable_bootstrap is true");
        let mut cdc_rx = response.receiver;

        // Drain the entire bootstrap snapshot. Bootstrap events stop (channel
        // closes) once the snapshot completes and the boundary is published.
        let mut bootstrap_ids: HashMap<i64, usize> = HashMap::new();
        loop {
            match tokio::time::timeout(Duration::from_secs(60), bootstrap_rx.recv()).await {
                Ok(Some(event)) => {
                    if let SourceChange::Insert { element } = &event.change {
                        if let Some(id) =
                            element_id_int(element.get_reference().element_id.as_ref())
                        {
                            *bootstrap_ids.entry(id).or_default() += 1;
                        }
                    }
                }
                Ok(None) => break,
                Err(_) => anyhow::bail!("Timed out draining bootstrap snapshot"),
            }
        }

        anyhow::ensure!(
            bootstrap_ids.len() == SEED_COUNT as usize,
            "bootstrap should snapshot every seed row exactly once (got {})",
            bootstrap_ids.len()
        );
        for id in 1..=SEED_COUNT {
            anyhow::ensure!(
                bootstrap_ids.get(&id).copied().unwrap_or_default() == 1,
                "seed row {id} missing or duplicated in bootstrap snapshot"
            );
        }

        // Bootstrap is complete and the boundary is published. Mutations now are
        // strictly after the boundary and must each be delivered exactly once by
        // CDC, with no seed rows replayed.
        let insert_id = SEED_COUNT + 1000;
        execute_sql(
            &mut client,
            &format!(
                "INSERT INTO dbo.Products (ProductId, Name, Price) VALUES ({insert_id}, 'PostBoundary', 9.99);"
            ),
        )
        .await?;
        execute_sql(
            &mut client,
            "UPDATE dbo.Products SET Name = 'UpdatedDuringBootstrap' WHERE ProductId = 1;",
        )
        .await?;
        execute_sql(&mut client, "DELETE FROM dbo.Products WHERE ProductId = 2;").await?;

        let mut inserts: HashMap<i64, usize> = HashMap::new();
        let mut updates: HashMap<i64, usize> = HashMap::new();
        let mut deletes: HashMap<i64, usize> = HashMap::new();
        let started = Instant::now();
        let mut idle_since = Instant::now();
        while started.elapsed() < Duration::from_secs(60) {
            match tokio::time::timeout(Duration::from_millis(500), cdc_rx.recv()).await {
                Ok(Ok(wrapper)) => {
                    idle_since = Instant::now();
                    if let SourceEvent::Change(change) = &wrapper.event {
                        if let Some(id) =
                            element_id_int(change.get_reference().element_id.as_ref())
                        {
                            match change {
                                SourceChange::Insert { .. } => {
                                    *inserts.entry(id).or_default() += 1
                                }
                                SourceChange::Update { .. } | SourceChange::Replace { .. } => {
                                    *updates.entry(id).or_default() += 1
                                }
                                SourceChange::Delete { .. } => {
                                    *deletes.entry(id).or_default() += 1
                                }
                                SourceChange::Future { .. } => {}
                            }
                        }
                    }
                }
                Ok(Err(_)) => break,
                Err(_) => {
                    let done = inserts.get(&insert_id) == Some(&1)
                        && updates.get(&1) == Some(&1)
                        && deletes.get(&2) == Some(&1);
                    if done && idle_since.elapsed() >= Duration::from_secs(2) {
                        break;
                    }
                }
            }
        }

        // No gap: every post-boundary change delivered exactly once.
        anyhow::ensure!(
            inserts.get(&insert_id) == Some(&1),
            "post-boundary insert missing or duplicated in CDC stream: {inserts:?}"
        );
        anyhow::ensure!(
            updates.get(&1) == Some(&1),
            "post-boundary update missing or duplicated in CDC stream: {updates:?}"
        );
        anyhow::ensure!(
            deletes.get(&2) == Some(&1),
            "post-boundary delete missing or duplicated in CDC stream: {deletes:?}"
        );

        // No overlap: CDC must not replay any pre-boundary seed row. The only
        // change events permitted are the three post-boundary mutations.
        anyhow::ensure!(
            inserts.len() == 1,
            "unexpected extra inserts (CDC replayed pre-boundary events): {inserts:?}"
        );
        anyhow::ensure!(
            updates.len() == 1,
            "unexpected extra updates (CDC replayed pre-boundary events): {updates:?}"
        );
        anyhow::ensure!(
            deletes.len() == 1,
            "unexpected extra deletes (CDC replayed pre-boundary events): {deletes:?}"
        );

        source.stop().await.context("Failed to stop MSSQL source")?;
        mssql.cleanup().await;

        Ok::<(), anyhow::Error>(())
    })
    .await;

    match result {
        Ok(inner) => inner?,
        Err(_) => anyhow::bail!("test_mssql_bootstrap_cdc_overlap_handover timed out"),
    }

    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker: SQL Server container (x86_64 only)"] // Run with: cargo test -p drasi-source-mssql --test integration_test -- --ignored --nocapture
#[cfg(not(target_arch = "aarch64"))]
async fn test_mssql_schema_discovery_end_to_end() -> Result<()> {
    let _logging = drasi_lib::init_default_subscriber().expect("initialize component logging");

    let result = tokio::time::timeout(Duration::from_secs(300), async {
        let mssql = setup_mssql()
            .await
            .context("Failed to start MSSQL container")?;
        let db_config = prepare_database(mssql.config())
            .await
            .context("Failed to prepare MSSQL database")?;

        let source = MsSqlSource::builder(source_id())
            .with_host(&db_config.host)
            .with_port(db_config.port)
            .with_database(&db_config.database)
            .with_user(&db_config.user)
            .with_password(&db_config.password)
            .with_table(TEST_TABLE)
            .with_poll_interval_ms(500)
            .with_start_position(StartPosition::Current)
            .with_trust_server_certificate(true)
            .build()
            .context("Failed to build MSSQL source")?;

        let core = DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_id("mssql-schema-test")
            .with_source(component_name(SOURCE_ID), source)
            .build()
            .await
            .context("Failed to build DrasiLib")?;

        core.start().await.context("Failed to start DrasiLib")?;

        let schema = core
            .get_source_schema_by_name(&component_name(SOURCE_ID))
            .await
            .context("Failed to fetch MSSQL source schema")?
            .expect("MSSQL source should report schema");

        assert!(schema.nodes.iter().any(|node| node.label == "Products"));
        let products = schema
            .nodes
            .iter()
            .find(|node| node.label == "Products")
            .expect("Products schema should exist");
        assert!(products
            .properties
            .iter()
            .any(|property| property.name == "ProductId"));
        assert!(products
            .properties
            .iter()
            .any(|property| property.name == "Name"));
        assert!(products
            .properties
            .iter()
            .any(|property| property.name == "Price"));

        core.stop().await.ok();
        mssql.cleanup().await;

        Ok::<(), anyhow::Error>(())
    })
    .await;

    result??;
    Ok(())
}

// ============================================================================
// Checkpoint / Recovery Integration Tests
// ============================================================================

// ============================================================================
// Multi-query replay filtering test.
//
// Verifies that when two queries have different checkpoints and the source
// rewinds to the earlier checkpoint, per-subscriber position filtering
// prevents the more-advanced query from seeing duplicate events.
// ============================================================================

// ============================================================================
// FFI boundary test — verifies checkpoint/recovery through cdylib plugins.
//
// This is the same stop/insert/restart scenario as the test above, but the
// MSSQL source and bootstrap are loaded as cdylib plugins through the FFI
// vtable boundary — the same path used by drasi-server in production.
//
// This catches bugs where position_handle, bootstrap_result_receiver, or
// supports_replay are not wired through FFI and checkpoint data silently
// fails to persist.
// ============================================================================

// ============================================================================
// Regression tests for issue #603
//
//  Bug 1: `effective_from` is hardcoded to 0 in the MS SQL source and
//         bootstrapper, so `drasi.changeDateTime()` always returns epoch.
//  Bug 2: bootstrap and CDC generate *different* element IDs for the same row
//         (e.g. `Products:1` vs `dbo.Products:1` when the source and bootstrap
//         are configured with differently-formatted table names), so an UPDATE
//         delivered via CDC creates a duplicate node instead of updating the
//         bootstrapped node in place.
//
// These tests are written to FAIL against the current (buggy) code and PASS
// once the fixes land. The existing `element_id_int` helper deliberately
// strips the table prefix, so Bug 2 can only be observed by comparing the
// FULL element id (see `test_mssql_bootstrap_cdc_element_id_match`).
// ============================================================================

/// Plausible `effective_from` range in milliseconds (2001-09-09 .. 2100-01-01),
/// used to assert the timestamp is a real millisecond epoch and not 0 / nanos.
const PLAUSIBLE_MS_RANGE: std::ops::RangeInclusive<u64> = 1_000_000_000_000..=4_102_444_800_000;

/// Subscribe directly to a started source and return its bootstrap + CDC receivers.
async fn subscribe_direct(
    source: &MsSqlSource,
    query_id: drasi_core::ComponentId,
) -> Result<(
    tokio::sync::mpsc::Receiver<drasi_lib::channels::BootstrapEvent>,
    Box<dyn drasi_lib::channels::ChangeReceiver<drasi_lib::channels::SourceEventWrapper>>,
)> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        if source.status().await == ComponentStatus::Running {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    anyhow::ensure!(
        source.status().await == ComponentStatus::Running,
        "MSSQL source did not reach Running state"
    );

    let settings = SourceSubscriptionSettings {
        source_id: source_id(),
        enable_bootstrap: true,
        query_id,
        nodes: HashSet::from(["Products".to_string()]),
        relations: HashSet::new(),
        resume_from: None,
        resume_sequence: None,
        request_position_handle: true,
    };
    let response = source
        .subscribe(settings)
        .await
        .context("Failed to subscribe to MSSQL source")?;
    let bootstrap_rx = response
        .bootstrap_receiver
        .expect("bootstrap_receiver should be present when enable_bootstrap is true");
    Ok((bootstrap_rx, response.receiver))
}

/// Bug 1: `effective_from` must be a real millisecond timestamp (not 0) for
/// both the bootstrap snapshot and live CDC changes. `drasi.changeDateTime()`
/// is a thin wrapper over `effective_from`, so a non-zero value here is exactly
/// what makes `changeDateTime()` return a real time instead of epoch 0.
#[tokio::test]
#[ignore = "requires Docker: SQL Server container (x86_64 only)"] // Run with: cargo test -p drasi-source-mssql --test integration_test -- --ignored --nocapture
#[cfg(not(target_arch = "aarch64"))]
async fn test_mssql_effective_from_populated() -> Result<()> {
    let _logging = drasi_lib::init_default_subscriber().expect("initialize component logging");

    let result = tokio::time::timeout(Duration::from_secs(300), async {
        let mssql = setup_mssql()
            .await
            .context("Failed to start MSSQL container")?;
        let db_config = prepare_database(mssql.config())
            .await
            .context("Failed to prepare MSSQL database")?;

        // Seed one row BEFORE subscribing so it is part of the bootstrap snapshot.
        let mut client = db_config.connect().await?;
        execute_sql(
            &mut client,
            "INSERT INTO dbo.Products (ProductId, Name, Price) VALUES (1, 'Seed1', 1.00);",
        )
        .await?;
        sleep(Duration::from_secs(5)).await;

        let bootstrap_provider = MsSqlBootstrapProvider::builder()
            .with_host(&db_config.host)
            .with_port(db_config.port)
            .with_database(&db_config.database)
            .with_user(&db_config.user)
            .with_password(&db_config.password)
            .with_tables(vec![TEST_TABLE.to_string()])
            .build()
            .context("Failed to build MSSQL bootstrap provider")?;

        let source = MsSqlSource::builder(source_id())
            .with_host(&db_config.host)
            .with_port(db_config.port)
            .with_database(&db_config.database)
            .with_user(&db_config.user)
            .with_password(&db_config.password)
            .with_table(TEST_TABLE)
            .with_poll_interval_ms(250)
            .with_start_position(StartPosition::Current)
            .with_trust_server_certificate(true)
            .with_bootstrap_provider(bootstrap_provider)
            .build()
            .context("Failed to build MSSQL source")?;

        source
            .start()
            .await
            .context("Failed to start MSSQL source")?;
        let (mut bootstrap_rx, mut cdc_rx) = subscribe_direct(
            &source,
            component_id("00000000-0000-0000-0000-000000000331"),
        )
        .await?;

        // Drain bootstrap; capture the seed row's effective_from.
        let mut bootstrap_eff: Option<u64> = None;
        loop {
            match tokio::time::timeout(Duration::from_secs(60), bootstrap_rx.recv()).await {
                Ok(Some(event)) => {
                    if let SourceChange::Insert { element } = &event.change {
                        if element_id_int(element.get_reference().element_id.as_ref()) == Some(1) {
                            bootstrap_eff = Some(element.get_effective_from());
                        }
                    }
                }
                Ok(None) => break,
                Err(_) => anyhow::bail!("Timed out draining bootstrap snapshot"),
            }
        }
        let bootstrap_eff = bootstrap_eff.context("bootstrap did not emit seed row 1")?;
        anyhow::ensure!(
            bootstrap_eff != 0,
            "BUG 1: bootstrap effective_from is 0 (drasi.changeDateTime() would be epoch)"
        );
        anyhow::ensure!(
            PLAUSIBLE_MS_RANGE.contains(&bootstrap_eff),
            "bootstrap effective_from {bootstrap_eff} is not a plausible millisecond timestamp"
        );

        // Live CDC changes must also carry a real effective_from.
        execute_sql(
            &mut client,
            "UPDATE dbo.Products SET Name = 'Seed1b' WHERE ProductId = 1;",
        )
        .await?;
        execute_sql(
            &mut client,
            "INSERT INTO dbo.Products (ProductId, Name, Price) VALUES (2, 'Seed2', 2.00);",
        )
        .await?;

        let mut cdc_effs: Vec<u64> = Vec::new();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(30) && cdc_effs.len() < 2 {
            match tokio::time::timeout(Duration::from_millis(500), cdc_rx.recv()).await {
                Ok(Ok(wrapper)) => {
                    if let SourceEvent::Change(change) = &wrapper.event {
                        cdc_effs.push(change.get_transaction_time());
                    }
                }
                Ok(Err(_)) => break,
                Err(_) => {}
            }
        }
        anyhow::ensure!(!cdc_effs.is_empty(), "no CDC changes observed");
        for eff in &cdc_effs {
            anyhow::ensure!(
                *eff != 0,
                "BUG 1: CDC effective_from is 0 (drasi.changeDateTime() would be epoch)"
            );
            anyhow::ensure!(
                PLAUSIBLE_MS_RANGE.contains(eff),
                "CDC effective_from {eff} is not a plausible millisecond timestamp"
            );
        }

        source.stop().await.context("Failed to stop MSSQL source")?;
        mssql.cleanup().await;
        Ok::<(), anyhow::Error>(())
    })
    .await;

    match result {
        Ok(inner) => inner?,
        Err(_) => anyhow::bail!("test_mssql_effective_from_populated timed out"),
    }

    Ok(())
}

/// Bug 2 (root cause): bootstrap and CDC must produce the SAME full element id
/// for the same row, even when the source and bootstrap are configured with
/// differently-formatted table names. Here the source is configured with the
/// schema-qualified `dbo.Products` (required for CDC) while the bootstrap is
/// configured with the bare `Products`. Today this yields `dbo.Products:1` from
/// CDC and `Products:1` from bootstrap — a mismatch that makes an UPDATE create
/// a duplicate node.
#[tokio::test]
#[ignore = "requires Docker: SQL Server container (x86_64 only)"]
#[cfg(not(target_arch = "aarch64"))]
async fn test_mssql_bootstrap_cdc_element_id_match() -> Result<()> {
    let _logging = drasi_lib::init_default_subscriber().expect("initialize component logging");

    let result = tokio::time::timeout(Duration::from_secs(300), async {
        let mssql = setup_mssql()
            .await
            .context("Failed to start MSSQL container")?;
        let db_config = prepare_database(mssql.config())
            .await
            .context("Failed to prepare MSSQL database")?;

        let mut client = db_config.connect().await?;
        execute_sql(
            &mut client,
            "INSERT INTO dbo.Products (ProductId, Name, Price) VALUES (1, 'Parking', 1.00);",
        )
        .await?;
        sleep(Duration::from_secs(5)).await;

        // Deliberately divergent table-name formats (the real-world trigger).
        let bootstrap_provider = MsSqlBootstrapProvider::builder()
            .with_host(&db_config.host)
            .with_port(db_config.port)
            .with_database(&db_config.database)
            .with_user(&db_config.user)
            .with_password(&db_config.password)
            .with_tables(vec!["Products".to_string()]) // bare
            .build()
            .context("Failed to build MSSQL bootstrap provider")?;

        let source = MsSqlSource::builder(source_id())
            .with_host(&db_config.host)
            .with_port(db_config.port)
            .with_database(&db_config.database)
            .with_user(&db_config.user)
            .with_password(&db_config.password)
            .with_table(TEST_TABLE) // schema-qualified dbo.Products
            .with_poll_interval_ms(250)
            .with_start_position(StartPosition::Current)
            .with_trust_server_certificate(true)
            .with_bootstrap_provider(bootstrap_provider)
            .build()
            .context("Failed to build MSSQL source")?;

        source
            .start()
            .await
            .context("Failed to start MSSQL source")?;
        let (mut bootstrap_rx, mut cdc_rx) = subscribe_direct(
            &source,
            component_id("00000000-0000-0000-0000-000000000332"),
        )
        .await?;

        // Capture the FULL element id the bootstrap produced for row 1.
        let mut bootstrap_id: Option<String> = None;
        loop {
            match tokio::time::timeout(Duration::from_secs(60), bootstrap_rx.recv()).await {
                Ok(Some(event)) => {
                    if let SourceChange::Insert { element } = &event.change {
                        let id = element.get_reference().element_id.to_string();
                        if element_id_int(&id) == Some(1) {
                            bootstrap_id = Some(id);
                        }
                    }
                }
                Ok(None) => break,
                Err(_) => anyhow::bail!("Timed out draining bootstrap snapshot"),
            }
        }
        let bootstrap_id = bootstrap_id.context("bootstrap did not emit row 1")?;

        // Update row 1 via CDC and capture the FULL element id CDC produced.
        execute_sql(
            &mut client,
            "UPDATE dbo.Products SET Name = 'Curbside' WHERE ProductId = 1;",
        )
        .await?;

        let mut cdc_id: Option<String> = None;
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(30) {
            match tokio::time::timeout(Duration::from_millis(500), cdc_rx.recv()).await {
                Ok(Ok(wrapper)) => {
                    if let SourceEvent::Change(change) = &wrapper.event {
                        let id = change.get_reference().element_id.to_string();
                        if element_id_int(&id) == Some(1) {
                            cdc_id = Some(id);
                            break;
                        }
                    }
                }
                Ok(Err(_)) => break,
                Err(_) => {}
            }
        }
        let cdc_id = cdc_id.context("no CDC change observed for row 1")?;

        anyhow::ensure!(
            bootstrap_id == cdc_id,
            "BUG 2: bootstrap element id ({bootstrap_id}) != CDC element id ({cdc_id}); \
             an UPDATE will create a duplicate node instead of updating in place"
        );

        source.stop().await.context("Failed to stop MSSQL source")?;
        mssql.cleanup().await;
        Ok::<(), anyhow::Error>(())
    })
    .await;

    match result {
        Ok(inner) => inner?,
        Err(_) => anyhow::bail!("test_mssql_bootstrap_cdc_element_id_match timed out"),
    }

    Ok(())
}
