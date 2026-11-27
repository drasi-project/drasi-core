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

mod postgres_helpers;

use anyhow::Result;
use bytes::Bytes;
use drasi_bootstrap_postgres::{
    PostgresBootstrapConfig, PostgresBootstrapProvider, SslMode as BootstrapSslMode,
    TableKeyConfig as BootstrapTableKeyConfig,
};
use drasi_core::models::SourceChange;
use drasi_lib::channels::SourceEvent;
use drasi_lib::ComponentStatus;
use drasi_lib::{config::SourceSubscriptionSettings, DrasiLib, Source, SourceError};
use drasi_source_postgres::{
    PostgresReplicationSource, PostgresSourceConfig, SslMode, TableKeyConfig,
};
use postgres_helpers::{
    create_logical_replication_slot, create_publication, create_test_table, delete_test_row,
    grant_replication, grant_table_access, insert_test_row, setup_replication_postgres,
    update_test_row,
};
use serial_test::serial;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TEST_TABLE: &str = "users";
const TEST_PUBLICATION: &str = "drasi_test_pub";

fn init_logging() {
    let _logging = drasi_lib::init_default_subscriber().expect("initialize component logging");
}

fn slot_name() -> String {
    format!("drasi_slot_{}", uuid::Uuid::new_v4().simple())
}

/// Bind a standalone runtime context (as DrasiLib would) and start the source.
async fn bind_and_start(source: &PostgresReplicationSource) -> Result<()> {
    let (update_tx, mut update_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move { while update_rx.recv().await.is_some() {} });
    source
        .bind_runtime_context(drasi_lib::context::SourceRuntimeContext::new(
            "postgres-integration",
            source.id().clone(),
            None,
            update_tx,
            None,
        ))
        .await;
    source.start().await
}

/// Poll a source until it reaches Running state (or timeout after 10s).
async fn wait_for_source_running(source: &PostgresReplicationSource) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if source.status().await == ComponentStatus::Running {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Source did not reach Running state within 10s");
}

async fn wait_for_core_source_running(
    core: &DrasiLib,
    source_name: &drasi_core::ComponentName,
) -> Result<()> {
    let start = Instant::now();
    loop {
        if core.get_source_status_by_name(source_name).await? == ComponentStatus::Running {
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(20) {
            anyhow::bail!("Timed out waiting for source `{source_name}` to run")
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Build a test core that hosts only the replication source for the default
/// `users` table.
async fn build_core(
    config: &postgres_helpers::ReplicationPostgresConfig,
    slot_name: String,
) -> Result<Arc<DrasiLib>> {
    let source_config = PostgresSourceConfig {
        host: config.host.clone(),
        port: config.port,
        database: config.database.clone(),
        user: config.user.clone(),
        password: config.password.clone(),
        tables: vec![TEST_TABLE.to_string()],
        slot_name,
        publication_name: TEST_PUBLICATION.to_string(),
        ssl_mode: SslMode::Disable,
        table_keys: vec![TableKeyConfig {
            table: TEST_TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    };

    let bootstrap_provider = PostgresBootstrapProvider::new(PostgresBootstrapConfig {
        host: source_config.host.clone(),
        port: source_config.port,
        database: source_config.database.clone(),
        user: source_config.user.clone(),
        password: source_config.password.clone(),
        tables: source_config.tables.clone(),
        slot_name: source_config.slot_name.clone(),
        publication_name: source_config.publication_name.clone(),
        ssl_mode: BootstrapSslMode::Disable,
        table_keys: vec![BootstrapTableKeyConfig {
            table: TEST_TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    });

    let source = PostgresReplicationSource::builder(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000a2")
            .expect("fixture UUID"),
    )
    .with_config(source_config)
    .with_bootstrap_provider(bootstrap_provider)
    .build()?;

    Ok(Arc::new(
        DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_id("pg-test-core")
            .with_source(
                drasi_core::ComponentName::try_new("pg-test-source")
                    .expect("fixture component name"),
                source,
            )
            .build()
            .await?,
    ))
}

#[tokio::test]
#[serial]
#[ignore = "requires Docker: PostgreSQL container"]
async fn test_source_connects_and_starts() -> Result<()> {
    init_logging();

    let pg = setup_replication_postgres().await;
    let client = pg.get_client().await?;

    grant_replication(&client, "postgres").await?;
    create_test_table(&client, TEST_TABLE).await?;
    grant_table_access(&client, TEST_TABLE, "postgres").await?;
    create_publication(&client, TEST_PUBLICATION, &[TEST_TABLE.to_string()]).await?;

    let slot_name = slot_name();
    create_logical_replication_slot(&client, &slot_name).await?;

    let core = build_core(pg.config(), slot_name).await?;
    core.start().await?;

    wait_for_core_source_running(
        &core,
        &drasi_core::ComponentName::try_new("pg-test-source").expect("fixture component name"),
    )
    .await?;
    let status = core
        .get_source_status_by_name(
            &drasi_core::ComponentName::try_new("pg-test-source").expect("fixture component name"),
        )
        .await?;
    assert_eq!(status, drasi_lib::channels::ComponentStatus::Running);

    core.stop().await?;
    pg.cleanup().await;

    Ok(())
}

#[tokio::test]
#[serial]
#[ignore = "requires Docker: PostgreSQL container"]
async fn test_schema_discovery_reports_columns_end_to_end() -> Result<()> {
    init_logging();

    let pg = setup_replication_postgres().await;
    let client = pg.get_client().await?;

    grant_replication(&client, "postgres").await?;
    create_test_table(&client, TEST_TABLE).await?;
    grant_table_access(&client, TEST_TABLE, "postgres").await?;
    create_publication(&client, TEST_PUBLICATION, &[TEST_TABLE.to_string()]).await?;

    let slot_name = slot_name();
    create_logical_replication_slot(&client, &slot_name).await?;

    let core = build_core(pg.config(), slot_name).await?;
    core.start().await?;

    let schema = core
        .get_source_schema_by_name(
            &drasi_core::ComponentName::try_new("pg-test-source").expect("fixture component name"),
        )
        .await?
        .expect("postgres source should report schema");

    assert!(schema.nodes.iter().any(|node| node.label == TEST_TABLE));
    let users = schema
        .nodes
        .iter()
        .find(|node| node.label == TEST_TABLE)
        .expect("users schema should be present");
    assert!(users
        .properties
        .iter()
        .any(|property| property.name == "id"));
    assert!(users
        .properties
        .iter()
        .any(|property| property.name == "name"));

    core.stop().await?;
    pg.cleanup().await;

    Ok(())
}

/// Extract the trailing integer primary key from an element id of the form
/// `table:pk` (e.g. `users:42` → 42).
fn element_id_int(element_id: &str) -> Option<i64> {
    element_id.rsplit(':').next()?.parse::<i64>().ok()
}

#[tokio::test]
#[serial]
#[ignore = "requires Docker: PostgreSQL container"]
async fn test_bootstrap_cdc_handover_has_no_overlap_or_gap() -> Result<()> {
    init_logging();

    let pg = setup_replication_postgres().await;
    let client = pg.get_client().await?;

    grant_replication(&client, "postgres").await?;
    create_test_table(&client, TEST_TABLE).await?;
    grant_table_access(&client, TEST_TABLE, "postgres").await?;
    create_publication(&client, TEST_PUBLICATION, &[TEST_TABLE.to_string()]).await?;

    // Seed rows BEFORE creating the replication slot so they are part of the
    // bootstrap snapshot but precede the slot watermark (and thus must never be
    // replayed by CDC).
    let seed_count = 1_000_i32;
    client
        .execute(
            &format!(
                "INSERT INTO {TEST_TABLE} (id, name) SELECT i, 'Seed ' || i::text FROM generate_series(1, $1) AS i"
            ),
            &[&seed_count],
        )
        .await?;

    let slot = slot_name();
    create_logical_replication_slot(&client, &slot).await?;

    // Build a source WITH a bootstrap provider so subscribing triggers the
    // bootstrap snapshot and the bootstrap-to-CDC boundary handover.
    let source_config = build_source_config(pg.config(), slot.clone());
    let bootstrap_config = PostgresBootstrapConfig {
        host: source_config.host.clone(),
        port: source_config.port,
        database: source_config.database.clone(),
        user: source_config.user.clone(),
        password: source_config.password.clone(),
        tables: source_config.tables.clone(),
        slot_name: source_config.slot_name.clone(),
        publication_name: source_config.publication_name.clone(),
        ssl_mode: BootstrapSslMode::Disable,
        table_keys: vec![BootstrapTableKeyConfig {
            table: TEST_TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    };
    let source = PostgresReplicationSource::builder(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000a3")
            .expect("fixture UUID"),
    )
    .with_config(source_config)
    .with_bootstrap_provider(PostgresBootstrapProvider::new(bootstrap_config))
    .build()?;

    bind_and_start(&source).await?;
    wait_for_source_running(&source).await;

    let mut settings = subscription_settings(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000a3")
            .expect("fixture UUID"),
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000003a")
            .expect("fixture UUID"),
        None,
        true,
    );
    settings.enable_bootstrap = true;
    settings.nodes = HashSet::from([TEST_TABLE.to_string()]);
    let response = source.subscribe(settings).await?;
    let mut bootstrap_rx = response
        .bootstrap_receiver
        .expect("bootstrap_receiver should be present when enable_bootstrap is true");
    let mut cdc_rx = response.receiver;

    // Drain the entire bootstrap snapshot. Bootstrap events stop (channel
    // closes) once the snapshot completes and the boundary is published.
    let mut bootstrap_ids: HashMap<i64, usize> = HashMap::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(30), bootstrap_rx.recv()).await {
            Ok(Some(event)) => {
                if let SourceChange::Insert { element } = &event.change {
                    if let Some(id) = element_id_int(element.get_reference().element_id.as_ref()) {
                        *bootstrap_ids.entry(id).or_default() += 1;
                    }
                }
            }
            Ok(None) => break,
            Err(_) => panic!("Timed out draining bootstrap snapshot"),
        }
    }

    assert_eq!(
        bootstrap_ids.len(),
        seed_count as usize,
        "bootstrap should snapshot every seed row exactly once (got {})",
        bootstrap_ids.len()
    );
    for id in 1..=i64::from(seed_count) {
        assert_eq!(
            bootstrap_ids.get(&id).copied().unwrap_or_default(),
            1,
            "seed row {id} missing or duplicated in bootstrap snapshot"
        );
    }

    // Bootstrap is complete and the boundary is published. Mutations performed
    // now are strictly after the boundary and must each be delivered exactly
    // once by CDC, with no seed rows replayed.
    let concurrent_insert_id = i64::from(seed_count) + 1;
    insert_test_row(
        &client,
        TEST_TABLE,
        concurrent_insert_id as i32,
        "Post Boundary",
    )
    .await?;
    update_test_row(&client, TEST_TABLE, 1, "Seed 1 Updated").await?;
    delete_test_row(&client, TEST_TABLE, 2).await?;

    let mut inserts: HashMap<i64, usize> = HashMap::new();
    let mut updates: HashMap<i64, usize> = HashMap::new();
    let mut deletes: HashMap<i64, usize> = HashMap::new();
    let started = Instant::now();
    let mut idle_since = Instant::now();
    while started.elapsed() < Duration::from_secs(30) {
        match tokio::time::timeout(Duration::from_millis(500), cdc_rx.recv()).await {
            Ok(Ok(wrapper)) => {
                idle_since = Instant::now();
                if let SourceEvent::Change(change) = &wrapper.event {
                    if let Some(id) = element_id_int(change.get_reference().element_id.as_ref()) {
                        match change {
                            SourceChange::Insert { .. } => *inserts.entry(id).or_default() += 1,
                            SourceChange::Update { .. } | SourceChange::Replace { .. } => {
                                *updates.entry(id).or_default() += 1
                            }
                            SourceChange::Delete { .. } => *deletes.entry(id).or_default() += 1,
                            SourceChange::Future { .. } => {}
                        }
                    }
                }
            }
            Ok(Err(_)) => break,
            Err(_) => {
                let total_inserts: usize = inserts.values().sum();
                let done = total_inserts == 1
                    && updates.get(&1) == Some(&1)
                    && deletes.get(&2) == Some(&1);
                if done && idle_since.elapsed() >= Duration::from_secs(2) {
                    break;
                }
            }
        }
    }

    // No gap: every post-boundary change was delivered exactly once. The
    // concurrent insert's decoded key is not asserted here; this test focuses on
    // structural delivery counts across the bootstrap/CDC handover boundary.
    let total_inserts: usize = inserts.values().sum();
    assert_eq!(
        total_inserts, 1,
        "post-boundary insert missing or duplicated in CDC stream: {inserts:?}"
    );
    assert_eq!(
        updates.get(&1),
        Some(&1),
        "post-boundary update missing or duplicated in CDC stream: {updates:?}"
    );
    assert_eq!(
        deletes.get(&2),
        Some(&1),
        "post-boundary delete missing or duplicated in CDC stream: {deletes:?}"
    );

    // No overlap: CDC must not replay any pre-boundary seed row. The only
    // change events permitted are the three post-boundary mutations.
    assert_eq!(
        inserts.len(),
        1,
        "unexpected extra inserts (CDC replayed pre-boundary events): {inserts:?}"
    );
    assert_eq!(
        updates.len(),
        1,
        "unexpected extra updates (CDC replayed pre-boundary events): {updates:?}"
    );
    assert_eq!(
        deletes.len(),
        1,
        "unexpected extra deletes (CDC replayed pre-boundary events): {deletes:?}"
    );

    source.stop().await?;
    pg.cleanup().await;

    Ok(())
}

// --- Replay / Resume support tests ---

fn build_source_config(
    config: &postgres_helpers::ReplicationPostgresConfig,
    slot_name: String,
) -> PostgresSourceConfig {
    PostgresSourceConfig {
        host: config.host.clone(),
        port: config.port,
        database: config.database.clone(),
        user: config.user.clone(),
        password: config.password.clone(),
        tables: vec![TEST_TABLE.to_string()],
        slot_name,
        publication_name: TEST_PUBLICATION.to_string(),
        ssl_mode: SslMode::Disable,
        table_keys: vec![TableKeyConfig {
            table: TEST_TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    }
}

fn build_source(
    config: &postgres_helpers::ReplicationPostgresConfig,
    slot_name: String,
) -> Result<PostgresReplicationSource> {
    PostgresReplicationSource::builder(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000a3")
            .expect("fixture UUID"),
    )
    .with_config(build_source_config(config, slot_name))
    .build()
}

fn subscription_settings(
    source_id: drasi_core::ComponentId,
    query_id: drasi_core::ComponentId,
    resume_from: Option<Bytes>,
    request_position_handle: bool,
) -> SourceSubscriptionSettings {
    SourceSubscriptionSettings {
        source_id,
        enable_bootstrap: false,
        query_id,
        nodes: HashSet::new(),
        relations: HashSet::new(),
        resume_from,
        resume_sequence: None,
        request_position_handle,
    }
}

/// Encode a Postgres LSN (u64) as a 16-byte `[commit_lsn | offset]` position
/// (offset 0) for `resume_from`, matching the source's position encoding.
fn lsn_to_bytes(lsn: u64) -> Bytes {
    let mut buf = Vec::with_capacity(16);
    buf.extend_from_slice(&lsn.to_be_bytes());
    buf.extend_from_slice(&0u64.to_be_bytes());
    Bytes::from(buf)
}

/// Test that subscribing with a resume position before the slot watermark
/// returns SourceError::PositionUnavailable.
#[tokio::test]
#[serial]
#[ignore = "requires Docker: PostgreSQL container"]
async fn test_resume_from_before_slot_watermark_returns_position_unavailable() -> Result<()> {
    init_logging();

    let pg = setup_replication_postgres().await;
    let client = pg.get_client().await?;

    grant_replication(&client, "postgres").await?;
    create_test_table(&client, TEST_TABLE).await?;
    grant_table_access(&client, TEST_TABLE, "postgres").await?;
    create_publication(&client, TEST_PUBLICATION, &[TEST_TABLE.to_string()]).await?;

    let slot = slot_name();
    create_logical_replication_slot(&client, &slot).await?;

    let source = build_source(pg.config(), slot)?;
    bind_and_start(&source).await?;

    // Wait for source to become running
    wait_for_source_running(&source).await;

    // Try to resume from LSN 1 — which is definitely before the slot's consistent_point
    let settings = subscription_settings(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000a3")
            .expect("fixture UUID"),
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000437")
            .expect("fixture UUID"),
        Some(lsn_to_bytes(1)),
        false,
    );
    let result = source.subscribe(settings).await;

    assert!(result.is_err(), "Expected PositionUnavailable error");
    let err = match result {
        Err(e) => e,
        Ok(_) => unreachable!("already asserted is_err"),
    };
    let source_err: &SourceError = err.downcast_ref().expect("should be SourceError");
    match source_err {
        SourceError::PositionUnavailable {
            source_id,
            requested,
            earliest_available,
        } => {
            assert_eq!(
                source_id,
                &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000a3")
                    .expect("fixture UUID")
            );
            assert_eq!(requested, &lsn_to_bytes(1));
            assert!(earliest_available.is_some());
        }
    }

    source.stop().await?;
    pg.cleanup().await;

    Ok(())
}

/// Test that the source dispatches events with source_position set to WAL LSN bytes.
/// After subscribing and inserting data, verify the received events carry source_position.
#[tokio::test]
#[serial]
#[ignore = "requires Docker: PostgreSQL container"]
async fn test_events_carry_source_position_bytes() -> Result<()> {
    init_logging();

    let pg = setup_replication_postgres().await;
    let client = pg.get_client().await?;

    grant_replication(&client, "postgres").await?;
    create_test_table(&client, TEST_TABLE).await?;
    grant_table_access(&client, TEST_TABLE, "postgres").await?;
    create_publication(&client, TEST_PUBLICATION, &[TEST_TABLE.to_string()]).await?;

    let slot = slot_name();
    create_logical_replication_slot(&client, &slot).await?;

    let source = build_source(pg.config(), slot)?;
    bind_and_start(&source).await?;

    // Wait for source to become running
    wait_for_source_running(&source).await;

    // Subscribe without resume (fresh subscriber)
    let settings = subscription_settings(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000a3")
            .expect("fixture UUID"),
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000438")
            .expect("fixture UUID"),
        None,
        true,
    );
    let response = source.subscribe(settings).await?;

    // Insert a row
    insert_test_row(&client, TEST_TABLE, 1, "Alice").await?;

    // Read from the change receiver
    let mut rx = response.receiver;
    let start = Instant::now();
    let timeout = Duration::from_secs(15);
    let mut found_event = false;

    while start.elapsed() < timeout {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Ok(event)) => {
                // Verify source_position is set and is 16 bytes
                // (`[ commit_lsn (8) | in-transaction offset (8) ]`, issue #599)
                assert!(
                    event.source_position.is_some(),
                    "Event should have source_position set"
                );
                let pos = event.source_position.as_ref().expect("already checked");
                assert_eq!(
                    pos.len(),
                    16,
                    "source_position should be 16 bytes (commit_lsn + offset)"
                );

                // The leading 8 bytes are the commit LSN and must be a valid (non-zero) LSN
                let lsn = u64::from_be_bytes(pos[..8].try_into().expect("8 bytes"));
                assert!(lsn > 0, "commit LSN should be non-zero");

                assert!(
                    event.sequence > 0,
                    "Postgres events should carry a positive framework sequence"
                );

                found_event = true;
                break;
            }
            Ok(Err(_)) => break,
            Err(_) => continue,
        }
    }

    assert!(found_event, "Should have received at least one event");

    source.stop().await?;
    pg.cleanup().await;

    Ok(())
}

/// Test that the source resumes from a WAL LSN and replays events from that point.
#[tokio::test]
#[serial]
#[ignore = "requires Docker: PostgreSQL container"]
async fn test_resume_subscription_replays_from_lsn() -> Result<()> {
    init_logging();

    let pg = setup_replication_postgres().await;
    let client = pg.get_client().await?;

    grant_replication(&client, "postgres").await?;
    create_test_table(&client, TEST_TABLE).await?;
    grant_table_access(&client, TEST_TABLE, "postgres").await?;
    create_publication(&client, TEST_PUBLICATION, &[TEST_TABLE.to_string()]).await?;

    let slot = slot_name();
    create_logical_replication_slot(&client, &slot).await?;

    let source = build_source(pg.config(), slot)?;
    bind_and_start(&source).await?;

    // Wait for source to become running
    wait_for_source_running(&source).await;

    // Subscribe (first subscriber) to capture the initial LSN
    let settings = subscription_settings(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000a3")
            .expect("fixture UUID"),
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000439")
            .expect("fixture UUID"),
        None,
        true,
    );
    let response = source.subscribe(settings).await?;
    let mut rx = response.receiver;

    // Insert rows
    insert_test_row(&client, TEST_TABLE, 1, "Alice").await?;
    insert_test_row(&client, TEST_TABLE, 2, "Bob").await?;

    // Collect both events and their source_positions
    let mut positions: Vec<Bytes> = Vec::new();
    let start = Instant::now();
    let timeout = Duration::from_secs(15);
    while positions.len() < 2 && start.elapsed() < timeout {
        match tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
            Ok(Ok(event)) => {
                if let Some(pos) = event.source_position.clone() {
                    positions.push(pos);
                }
            }
            Ok(Err(_)) => break,
            Err(_) => continue,
        }
    }
    assert_eq!(positions.len(), 2, "Should receive 2 events with positions");

    // Resume from the first event's position. Resume positions are exclusive
    // (`PositionComparator::position_reached` is strictly-after), so only the
    // second event should be replayed.
    let resume_lsn = positions[0].clone();
    source.stop().await?;
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Restart and subscribe with resume_from
    bind_and_start(&source).await?;
    wait_for_source_running(&source).await;

    let settings = subscription_settings(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000a3")
            .expect("fixture UUID"),
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000043a")
            .expect("fixture UUID"),
        Some(resume_lsn),
        true,
    );
    let response = source.subscribe(settings).await?;
    let mut rx2 = response.receiver;

    let mut replayed: Vec<Bytes> = Vec::new();
    let start2 = Instant::now();
    while start2.elapsed() < Duration::from_secs(5) {
        match tokio::time::timeout(Duration::from_millis(500), rx2.recv()).await {
            Ok(Ok(event)) => {
                if let Some(pos) = event.source_position.clone() {
                    replayed.push(pos);
                }
            }
            Ok(Err(_)) => break,
            Err(_) => continue,
        }
    }

    assert_eq!(
        replayed,
        vec![positions[1].clone()],
        "Resume should replay only events strictly after the resume position"
    );

    source.stop().await?;
    pg.cleanup().await;

    Ok(())
}

// ============================================================================
// Multi-query replay filtering test.
//
// Verifies that when two queries have different checkpoints and the source
// rewinds to the earlier checkpoint on restart, per-subscriber position
// filtering prevents the more-advanced query from seeing duplicate events.
// ============================================================================

/// Bootstrap ↔ CDC ElementValue parity for previously broken Postgres types
/// (issues #669, #670, #672).
///
/// - Bootstrap must not Null-out uuid/date/time/json/jsonb/bytea/arrays
/// - CDC must emit the row (not drop it) for uuid/date/time/jsonb
/// - Both paths must produce identical ElementValues for the same stored values
/// - NULL columns are present as ElementValue::Null on both paths
#[tokio::test]
#[serial]
#[ignore = "requires Docker: PostgreSQL container"]
async fn test_type_parity_bootstrap_and_cdc() -> Result<()> {
    use drasi_core::models::ElementValue;
    use ordered_float::OrderedFloat;
    use postgres_helpers::{create_type_parity_table, insert_type_parity_row};

    init_logging();

    const TABLE: &str = "type_parity";
    const PUBLICATION: &str = "drasi_type_parity_pub";

    let pg = setup_replication_postgres().await;
    let client = pg.get_client().await?;

    grant_replication(&client, "postgres").await?;
    create_type_parity_table(&client, TABLE).await?;
    grant_table_access(&client, TABLE, "postgres").await?;
    create_publication(&client, PUBLICATION, &[TABLE.to_string()]).await?;

    // Seed BEFORE slot → bootstrap path
    insert_type_parity_row(&client, TABLE, 1).await?;

    let slot = slot_name();
    create_logical_replication_slot(&client, &slot).await?;

    let source_config = PostgresSourceConfig {
        host: pg.config().host.clone(),
        port: pg.config().port,
        database: pg.config().database.clone(),
        user: pg.config().user.clone(),
        password: pg.config().password.clone(),
        tables: vec![TABLE.to_string()],
        slot_name: slot.clone(),
        publication_name: PUBLICATION.to_string(),
        ssl_mode: SslMode::Disable,
        table_keys: vec![TableKeyConfig {
            table: TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    };
    let bootstrap_config = PostgresBootstrapConfig {
        host: source_config.host.clone(),
        port: source_config.port,
        database: source_config.database.clone(),
        user: source_config.user.clone(),
        password: source_config.password.clone(),
        tables: source_config.tables.clone(),
        slot_name: source_config.slot_name.clone(),
        publication_name: source_config.publication_name.clone(),
        ssl_mode: BootstrapSslMode::Disable,
        table_keys: vec![BootstrapTableKeyConfig {
            table: TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    };

    let source = PostgresReplicationSource::builder(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000af")
            .expect("fixture UUID"),
    )
    .with_config(source_config)
    .with_bootstrap_provider(PostgresBootstrapProvider::new(bootstrap_config))
    .build()?;

    bind_and_start(&source).await?;
    wait_for_source_running(&source).await;

    let mut settings = subscription_settings(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000af")
            .expect("fixture UUID"),
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000043b")
            .expect("fixture UUID"),
        None,
        true,
    );
    settings.enable_bootstrap = true;
    settings.nodes = HashSet::from([TABLE.to_string()]);
    let response = source.subscribe(settings).await?;
    let mut bootstrap_rx = response
        .bootstrap_receiver
        .expect("bootstrap_receiver required");
    let mut cdc_rx = response.receiver;

    // Collect bootstrap properties for id=1
    let mut bootstrap_props: Option<drasi_core::models::ElementPropertyMap> = None;
    loop {
        match tokio::time::timeout(Duration::from_secs(30), bootstrap_rx.recv()).await {
            Ok(Some(event)) => {
                if let SourceChange::Insert { element } = event.change {
                    if element.get_property("id") == &ElementValue::Integer(1) {
                        bootstrap_props = Some(element.get_properties().clone());
                    }
                }
            }
            Ok(None) => break,
            Err(_) => panic!("Timed out draining bootstrap snapshot"),
        }
    }
    let bootstrap_props =
        bootstrap_props.expect("bootstrap should emit id=1 with typed properties");

    // Assert bootstrap did not Null-out critical types (#670)
    assert_ne!(
        bootstrap_props.get("u"),
        Some(&ElementValue::Null),
        "bootstrap uuid must not be Null"
    );
    assert_eq!(
        bootstrap_props.get("u"),
        Some(&ElementValue::String(Arc::from(
            "550e8400-e29b-41d4-a716-446655440000"
        )))
    );
    assert_eq!(
        bootstrap_props.get("d"),
        Some(&ElementValue::String(Arc::from("2024-06-15")))
    );
    assert!(
        matches!(bootstrap_props.get("t"), Some(ElementValue::String(s)) if s.starts_with("10:30:45")),
        "bootstrap time: {:?}",
        bootstrap_props.get("t")
    );
    assert!(
        matches!(bootstrap_props.get("j"), Some(ElementValue::String(s)) if s.contains("\"k\"")),
        "bootstrap json: {:?}",
        bootstrap_props.get("j")
    );
    assert!(
        matches!(bootstrap_props.get("jb"), Some(ElementValue::String(s)) if s.contains("\"k\"")),
        "bootstrap jsonb: {:?}",
        bootstrap_props.get("jb")
    );
    // bytea → base64 of raw bytes deadbeef
    assert_eq!(
        bootstrap_props.get("b"),
        Some(&ElementValue::String(Arc::from("3q2+7w==")))
    );
    assert!(
        matches!(bootstrap_props.get("ints"), Some(ElementValue::List(items)) if items.len() == 3),
        "bootstrap int array: {:?}",
        bootstrap_props.get("ints")
    );
    // numeric whole → Float
    assert_eq!(
        bootstrap_props.get("n_whole"),
        Some(&ElementValue::Float(OrderedFloat(4200.0)))
    );
    // char trimmed
    assert_eq!(
        bootstrap_props.get("c"),
        Some(&ElementValue::String(Arc::from("abc")))
    );
    // timestamp typed
    assert!(
        matches!(
            bootstrap_props.get("ts"),
            Some(ElementValue::LocalDateTime(_))
        ),
        "bootstrap ts: {:?}",
        bootstrap_props.get("ts")
    );
    assert!(
        matches!(
            bootstrap_props.get("tstz"),
            Some(ElementValue::ZonedDateTime(_))
        ),
        "bootstrap tstz: {:?}",
        bootstrap_props.get("tstz")
    );
    // NULL present
    assert_eq!(
        bootstrap_props.get("maybe_null"),
        Some(&ElementValue::Null),
        "bootstrap must include Null property key"
    );

    // Insert identical row via CDC (#669 — must not drop)
    insert_type_parity_row(&client, TABLE, 2).await?;

    let mut cdc_props: Option<drasi_core::models::ElementPropertyMap> = None;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(30) {
        match tokio::time::timeout(Duration::from_millis(500), cdc_rx.recv()).await {
            Ok(Ok(wrapper)) => {
                if let SourceEvent::Change(SourceChange::Insert { element }) = &wrapper.event {
                    if element.get_property("id") == &ElementValue::Integer(2) {
                        cdc_props = Some(element.get_properties().clone());
                        break;
                    }
                }
            }
            Ok(Err(_)) => break,
            Err(_) => {}
        }
    }
    let cdc_props =
        cdc_props.expect("CDC must emit insert for row with uuid/date/time/jsonb (#669)");

    // Compare every property except id (1 vs 2) for bootstrap id=1 vs cdc id=2 (#672)
    for key in [
        "u",
        "d",
        "t",
        "j",
        "jb",
        "b",
        "ints",
        "n_whole",
        "n_frac",
        "c",
        "ts",
        "tstz",
        "maybe_null",
    ] {
        let b = bootstrap_props.get(key);
        let c = cdc_props.get(key);
        // For timestamptz, compare UTC instant rather than offset representation
        if key == "tstz" {
            match (b, c) {
                (Some(ElementValue::ZonedDateTime(bt)), Some(ElementValue::ZonedDateTime(ct))) => {
                    assert_eq!(
                        bt.timestamp_micros(),
                        ct.timestamp_micros(),
                        "tstz instant mismatch bootstrap={bt:?} cdc={ct:?}"
                    );
                }
                other => panic!("tstz type mismatch: {other:?}"),
            }
            continue;
        }
        // json/jsonb string form may differ in whitespace; compare parsed JSON
        if key == "j" || key == "jb" {
            let bp = b.and_then(|v| match v {
                ElementValue::String(s) => serde_json::from_str::<serde_json::Value>(s).ok(),
                _ => None,
            });
            let cp = c.and_then(|v| match v {
                ElementValue::String(s) => serde_json::from_str::<serde_json::Value>(s).ok(),
                _ => None,
            });
            assert_eq!(bp, cp, "json key {key} mismatch bootstrap={b:?} cdc={c:?}");
            continue;
        }
        assert_eq!(b, c, "property `{key}` mismatch: bootstrap={b:?} cdc={c:?}");
    }

    // CDC Null present
    assert_eq!(
        cdc_props.get("maybe_null"),
        Some(&ElementValue::Null),
        "CDC must include Null property key"
    );

    source.stop().await?;
    pg.cleanup().await;
    Ok(())
}

/// Regression: UPDATE that leaves a TOASTed column untouched must omit that
/// property (not emit Null), so merge_missing_properties can keep the stored value.
#[tokio::test]
#[serial]
#[ignore = "requires Docker: PostgreSQL container"]
async fn test_toast_unchanged_omitted_on_update() -> Result<()> {
    use drasi_core::models::ElementValue;
    use postgres_helpers::execute_sql;

    init_logging();

    const TABLE: &str = "toast_omit";
    const PUBLICATION: &str = "drasi_toast_omit_pub";

    let pg = setup_replication_postgres().await;
    let client = pg.get_client().await?;

    grant_replication(&client, "postgres").await?;
    execute_sql(
        &client,
        &format!(
            "CREATE TABLE {TABLE} (
                id INTEGER PRIMARY KEY,
                big TEXT,
                other TEXT
            )"
        ),
    )
    .await?;
    execute_sql(
        &client,
        &format!("ALTER TABLE {TABLE} ALTER COLUMN big SET STORAGE EXTERNAL"),
    )
    .await?;
    execute_sql(
        &client,
        &format!("ALTER TABLE {TABLE} REPLICA IDENTITY FULL"),
    )
    .await?;
    grant_table_access(&client, TABLE, "postgres").await?;
    create_publication(&client, PUBLICATION, &[TABLE.to_string()]).await?;

    let big_val = "x".repeat(16 * 1024);
    client
        .execute(
            &format!("INSERT INTO {TABLE} (id, big, other) VALUES ($1, $2, $3)"),
            &[&1i32, &big_val.as_str(), &"before"],
        )
        .await?;

    let slot = slot_name();
    create_logical_replication_slot(&client, &slot).await?;

    let source_config = PostgresSourceConfig {
        host: pg.config().host.clone(),
        port: pg.config().port,
        database: pg.config().database.clone(),
        user: pg.config().user.clone(),
        password: pg.config().password.clone(),
        tables: vec![TABLE.to_string()],
        slot_name: slot.clone(),
        publication_name: PUBLICATION.to_string(),
        ssl_mode: SslMode::Disable,
        table_keys: vec![TableKeyConfig {
            table: TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    };
    let bootstrap_config = PostgresBootstrapConfig {
        host: source_config.host.clone(),
        port: source_config.port,
        database: source_config.database.clone(),
        user: source_config.user.clone(),
        password: source_config.password.clone(),
        tables: source_config.tables.clone(),
        slot_name: source_config.slot_name.clone(),
        publication_name: source_config.publication_name.clone(),
        ssl_mode: BootstrapSslMode::Disable,
        table_keys: vec![BootstrapTableKeyConfig {
            table: TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    };

    let source = PostgresReplicationSource::builder(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000b0")
            .expect("fixture UUID"),
    )
    .with_config(source_config)
    .with_bootstrap_provider(PostgresBootstrapProvider::new(bootstrap_config))
    .build()?;

    bind_and_start(&source).await?;
    wait_for_source_running(&source).await;

    let mut settings = subscription_settings(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000b0")
            .expect("fixture UUID"),
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000043c")
            .expect("fixture UUID"),
        None,
        true,
    );
    settings.enable_bootstrap = true;
    settings.nodes = HashSet::from([TABLE.to_string()]);
    let response = source.subscribe(settings).await?;
    let mut bootstrap_rx = response
        .bootstrap_receiver
        .expect("bootstrap_receiver required");
    let mut cdc_rx = response.receiver;

    loop {
        match tokio::time::timeout(Duration::from_secs(20), bootstrap_rx.recv()).await {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => break,
        }
    }

    client
        .execute(
            &format!("UPDATE {TABLE} SET other = $1 WHERE id = $2"),
            &[&"after", &1i32],
        )
        .await?;

    let mut saw_update = false;
    let mut big_on_update: Option<ElementValue> = None;
    let mut other_on_update: Option<ElementValue> = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), cdc_rx.recv()).await {
            Ok(Ok(wrapper)) => {
                if let SourceEvent::Change(SourceChange::Update { element, .. }) = &wrapper.event {
                    if element.get_property("id") == &ElementValue::Integer(1) {
                        saw_update = true;
                        big_on_update = element.get_properties().get("big").cloned();
                        other_on_update = element.get_properties().get("other").cloned();
                        break;
                    }
                }
            }
            Ok(Err(_)) => break,
            Err(_) => {}
        }
    }

    source.stop().await?;
    pg.cleanup().await;

    assert!(saw_update, "expected CDC UPDATE for id=1");
    assert_eq!(
        other_on_update,
        Some(ElementValue::String(Arc::from("after")))
    );
    assert!(
        big_on_update.is_none(),
        "unchanged TOAST column must be omitted, got {big_on_update:?}"
    );
    Ok(())
}

/// Regression: domain-over-integer must bootstrap as Integer, not Null.
#[tokio::test]
#[serial]
#[ignore = "requires Docker: PostgreSQL container"]
async fn test_domain_over_integer_bootstrap() -> Result<()> {
    use drasi_core::models::ElementValue;
    use postgres_helpers::execute_sql;

    init_logging();

    const TABLE: &str = "domain_int";
    const PUBLICATION: &str = "drasi_domain_int_pub";

    let pg = setup_replication_postgres().await;
    let client = pg.get_client().await?;

    grant_replication(&client, "postgres").await?;
    execute_sql(
        &client,
        "CREATE DOMAIN posint_dom AS integer CHECK (VALUE > 0)",
    )
    .await?;
    execute_sql(
        &client,
        &format!(
            "CREATE TABLE {TABLE} (
                id INTEGER PRIMARY KEY,
                n posint_dom
            )"
        ),
    )
    .await?;
    execute_sql(
        &client,
        &format!("ALTER TABLE {TABLE} REPLICA IDENTITY FULL"),
    )
    .await?;
    grant_table_access(&client, TABLE, "postgres").await?;
    create_publication(&client, PUBLICATION, &[TABLE.to_string()]).await?;

    execute_sql(
        &client,
        &format!("INSERT INTO {TABLE} (id, n) VALUES (1, 42::posint_dom)"),
    )
    .await?;

    let slot = slot_name();
    create_logical_replication_slot(&client, &slot).await?;

    let source_config = PostgresSourceConfig {
        host: pg.config().host.clone(),
        port: pg.config().port,
        database: pg.config().database.clone(),
        user: pg.config().user.clone(),
        password: pg.config().password.clone(),
        tables: vec![TABLE.to_string()],
        slot_name: slot.clone(),
        publication_name: PUBLICATION.to_string(),
        ssl_mode: SslMode::Disable,
        table_keys: vec![TableKeyConfig {
            table: TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    };
    let bootstrap_config = PostgresBootstrapConfig {
        host: source_config.host.clone(),
        port: source_config.port,
        database: source_config.database.clone(),
        user: source_config.user.clone(),
        password: source_config.password.clone(),
        tables: source_config.tables.clone(),
        slot_name: source_config.slot_name.clone(),
        publication_name: source_config.publication_name.clone(),
        ssl_mode: BootstrapSslMode::Disable,
        table_keys: vec![BootstrapTableKeyConfig {
            table: TABLE.to_string(),
            key_columns: vec!["id".to_string()],
        }],
    };

    let source = PostgresReplicationSource::builder(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000b1")
            .expect("fixture UUID"),
    )
    .with_config(source_config)
    .with_bootstrap_provider(PostgresBootstrapProvider::new(bootstrap_config))
    .build()?;

    bind_and_start(&source).await?;
    wait_for_source_running(&source).await;

    let mut settings = subscription_settings(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000b1")
            .expect("fixture UUID"),
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000043d")
            .expect("fixture UUID"),
        None,
        true,
    );
    settings.enable_bootstrap = true;
    settings.nodes = HashSet::from([TABLE.to_string()]);
    let response = source.subscribe(settings).await?;
    let mut bootstrap_rx = response
        .bootstrap_receiver
        .expect("bootstrap_receiver required");

    let mut n_val: Option<ElementValue> = None;
    loop {
        match tokio::time::timeout(Duration::from_secs(30), bootstrap_rx.recv()).await {
            Ok(Some(event)) => {
                if let SourceChange::Insert { element } = event.change {
                    if element.get_property("id") == &ElementValue::Integer(1) {
                        n_val = element.get_properties().get("n").cloned();
                    }
                }
            }
            Ok(None) => break,
            Err(_) => panic!("timeout draining bootstrap"),
        }
    }

    source.stop().await?;
    pg.cleanup().await;

    assert_eq!(
        n_val,
        Some(ElementValue::Integer(42)),
        "domain-over-integer must bootstrap as Integer(42), got {n_val:?}"
    );
    Ok(())
}
