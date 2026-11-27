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

//! Integration tests for MySQL source using testcontainers.

use drasi_core::models::SourceChange;
use drasi_lib::channels::SourceEvent;
use drasi_lib::config::SourceSubscriptionSettings;
use drasi_lib::{ComponentStatus, Source};
use mysql_async::prelude::*;
use mysql_async::Conn;
use shared_tests::fixture_attribution::{Attribution, Fixture};
use testcontainers::{runners::AsyncRunner, ContainerRequest, ImageExt};
use testcontainers_modules::mysql::Mysql;
use tokio::time::{sleep, timeout, Duration};

use drasi_bootstrap_mysql::MySqlBootstrapProvider;
use drasi_source_mysql::{MySqlReplicationSource, SslMode, StartPosition};

/// Workspace feature unification enables both Rustls providers, so the test
/// process must choose one before any TLS-capable client is constructed.
fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Extract the trailing integer primary key from an element id of the form
/// `table:pk` (e.g. `items:42` → 42).
fn element_id_int(element_id: &str) -> Option<i64> {
    element_id.rsplit(':').next()?.parse::<i64>().ok()
}

#[tokio::test]
#[ignore = "requires Docker: MySQL container"]
async fn test_mysql_bootstrap_cdc_overlap_handover_no_duplicates_or_gaps() {
    use std::collections::{HashMap, HashSet};

    let _logging = drasi_lib::init_default_subscriber().expect("initialize component logging");

    const SEED_COUNT: usize = 1_000;

    let result = timeout(Duration::from_secs(300), async {
        let (_container, port) = setup_mysql_container().await;
        prepare_mysql_database(port).await;

        // Seed rows BEFORE the source connects to the binlog so they are part
        // of the bootstrap snapshot and must never be replayed by CDC.
        let mut conn = test_conn(port).await;
        for batch_start in (1..=SEED_COUNT).step_by(100) {
            let values = (batch_start..batch_start + 100)
                .map(|id| format!("('Seed{id}', {id}.00)"))
                .collect::<Vec<_>>()
                .join(",");
            conn.query_drop(format!("INSERT INTO items (name, value) VALUES {values}"))
                .await
                .unwrap();
        }

        let bootstrap = MySqlBootstrapProvider::builder()
            .with_host("127.0.0.1")
            .with_port(port)
            .with_database("test")
            .with_user("test")
            .with_password("test")
            .with_tables(vec!["items".to_string()])
            .build()
            .unwrap();

        let source = MySqlReplicationSource::builder(
            drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000039")
                .expect("fixture UUID"),
        )
        .with_host("127.0.0.1")
        .with_port(port)
        .with_database("test")
        .with_user("test")
        .with_password("test")
        .with_tables(vec!["items".to_string()])
        .with_start_position(StartPosition::FromEnd)
        .with_bootstrap_provider(bootstrap)
        .build()
        .unwrap();

        let (updates, _status_rx) = tokio::sync::mpsc::channel(64);
        source
            .bind_runtime_context(drasi_lib::context::SourceRuntimeContext::new(
                "mysql-overlap-test",
                source.id().clone(),
                None,
                updates,
                None,
            ))
            .await;
        source.start().await.unwrap();
        for _ in 0..50 {
            if source.status().await == ComponentStatus::Running {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }

        let settings = SourceSubscriptionSettings {
            source_id: source.id().clone(),
            enable_bootstrap: true,
            query_id: drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000003a")
                .expect("fixture UUID"),
            nodes: HashSet::from(["items".to_string()]),
            relations: HashSet::new(),
            resume_from: None,
            resume_sequence: None,
            request_position_handle: true,
        };
        let response = source.subscribe(settings).await.unwrap();
        let mut bootstrap_rx = response
            .bootstrap_receiver
            .expect("bootstrap_receiver should be present when enable_bootstrap is true");
        let mut cdc_rx = response.receiver;

        // Drain the entire bootstrap snapshot.
        let mut bootstrap_ids: HashMap<i64, usize> = HashMap::new();
        loop {
            match timeout(Duration::from_secs(30), bootstrap_rx.recv()).await {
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
                Err(_) => panic!("Timed out draining MySQL bootstrap snapshot"),
            }
        }

        assert_eq!(
            bootstrap_ids.len(),
            SEED_COUNT,
            "bootstrap should snapshot every seed row exactly once (got {})",
            bootstrap_ids.len()
        );
        for id in 1..=SEED_COUNT as i64 {
            assert_eq!(
                bootstrap_ids.get(&id).copied().unwrap_or_default(),
                1,
                "seed row {id} missing or duplicated in bootstrap snapshot"
            );
        }

        // Bootstrap is complete and the boundary is published. Mutations now are
        // strictly after the boundary and must each be delivered exactly once by
        // CDC, with no seed rows replayed.
        let mut change_conn = test_conn(port).await;
        change_conn
            .query_drop("INSERT INTO items (name, value) VALUES ('PostBoundary', 1001.00)")
            .await
            .unwrap();
        change_conn
            .query_drop("UPDATE items SET name = 'Seed1Updated' WHERE id = 1")
            .await
            .unwrap();
        change_conn
            .query_drop("DELETE FROM items WHERE id = 2")
            .await
            .unwrap();
        change_conn.disconnect().await.unwrap();

        let mut inserts: HashMap<i64, usize> = HashMap::new();
        let mut updates: HashMap<i64, usize> = HashMap::new();
        let mut deletes: HashMap<i64, usize> = HashMap::new();
        let started = std::time::Instant::now();
        let mut idle_since = std::time::Instant::now();
        while started.elapsed() < Duration::from_secs(30) {
            match timeout(Duration::from_millis(500), cdc_rx.recv()).await {
                Ok(Ok(wrapper)) => {
                    idle_since = std::time::Instant::now();
                    if let SourceEvent::Change(change) = &wrapper.event {
                        if let Some(id) = element_id_int(change.get_reference().element_id.as_ref())
                        {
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

        // No gap: every post-boundary change was delivered exactly once.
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

        // No overlap: the only change events permitted are the three
        // post-boundary mutations; no pre-boundary seed row may be replayed.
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

        source.stop().await.unwrap();
        conn.disconnect().await.unwrap();
    })
    .await;

    assert!(
        result.is_ok(),
        "test_mysql_bootstrap_cdc_overlap_handover_no_duplicates_or_gaps timed out"
    );
}

// --- Checkpoint Recovery Integration Tests ---

async fn start_mysql_fixture(
    mut request: ContainerRequest<Mysql>,
    fixture_source: &'static str,
) -> anyhow::Result<testcontainers::ContainerAsync<Mysql>> {
    install_crypto_provider();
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

/// Helper to start a MySQL container with replication and GTID enabled.
#[allow(clippy::unwrap_used)]
async fn setup_mysql_container() -> (testcontainers::ContainerAsync<Mysql>, u16) {
    setup_mysql_container_with_gtid(true).await
}

#[allow(clippy::unwrap_used)]
async fn setup_mysql_container_with_gtid(
    gtid_enabled: bool,
) -> (testcontainers::ContainerAsync<Mysql>, u16) {
    install_crypto_provider();
    let mysql_image = Mysql::default()
        .with_env_var("MYSQL_DATABASE", "test")
        .with_env_var("MYSQL_USER", "test")
        .with_env_var("MYSQL_PASSWORD", "test")
        .with_env_var("MYSQL_ROOT_PASSWORD", "root")
        .with_env_var("MYSQL_AUTHENTICATION_PLUGIN", "mysql_native_password")
        .with_cmd(vec![
            "--log-bin=mysql-bin",
            "--binlog-format=ROW",
            "--binlog-row-image=FULL",
            "--binlog-row-metadata=FULL",
            "--server-id=1",
            if gtid_enabled {
                "--gtid-mode=ON"
            } else {
                "--gtid-mode=OFF"
            },
            if gtid_enabled {
                "--enforce-gtid-consistency=ON"
            } else {
                "--enforce-gtid-consistency=OFF"
            },
        ]);

    let container = start_mysql_fixture(
        mysql_image,
        "components/sources/mysql/tests/integration_test.rs",
    )
    .await
    .unwrap();
    let port = container.get_host_port_ipv4(3306).await.unwrap();
    (container, port)
}

/// Create the test table and grant replication privileges.
#[allow(clippy::unwrap_used)]
async fn prepare_mysql_database(port: u16) {
    let root_opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(port)
        .user(Some("root"))
        .pass(Some("root"))
        .db_name(Some("test"));

    let mut conn = Conn::new(root_opts).await.unwrap();

    // Wait for MySQL to be fully ready
    for _ in 0..20 {
        if conn.query_drop("SELECT 1").await.is_ok() {
            break;
        }
        sleep(Duration::from_millis(500)).await;
    }

    conn.query_drop(
        "CREATE TABLE items (
            id INT AUTO_INCREMENT PRIMARY KEY,
            name VARCHAR(255) NOT NULL,
            value DECIMAL(10,2) NOT NULL
        )",
    )
    .await
    .unwrap();

    conn.query_drop("CREATE USER IF NOT EXISTS 'test'@'%' IDENTIFIED BY 'test'")
        .await
        .unwrap();
    conn.query_drop("GRANT REPLICATION SLAVE, REPLICATION CLIENT ON *.* TO 'test'@'%'")
        .await
        .unwrap();
    conn.query_drop("GRANT SELECT, INSERT, UPDATE, DELETE ON test.* TO 'test'@'%'")
        .await
        .unwrap();
    conn.query_drop("FLUSH PRIVILEGES").await.unwrap();
    conn.disconnect().await.unwrap();
}

/// Get a test connection.
#[allow(clippy::unwrap_used)]
async fn test_conn(port: u16) -> Conn {
    let opts = mysql_async::OptsBuilder::default()
        .ip_or_hostname("127.0.0.1")
        .tcp_port(port)
        .user(Some("test"))
        .pass(Some("test"))
        .db_name(Some("test"));
    Conn::new(opts).await.unwrap()
}

/// Verifies that `SslMode::IfAvailable` performs a real TLS handshake against a
/// TLS-advertising MySQL server — not just the plaintext fallback. This
/// exercises the rustls crypto provider end-to-end: if no provider is wired in,
/// the handshake panics instead of connecting, so this test would fail. It also
/// asserts the session is actually encrypted (non-empty `Ssl_cipher`) rather
/// than a silent plaintext downgrade.
///
/// Run with:
/// `cargo test -p drasi-source-mysql --test integration_test -- --ignored`
#[tokio::test]
#[ignore = "requires Docker: MySQL container"]
#[allow(clippy::unwrap_used)]
async fn test_if_available_negotiates_tls_against_real_server() {
    use drasi_mysql_common::{connect_with_ssl_mode, SslMode};
    use mysql_async::prelude::Query;

    let (_container, port) = setup_mysql_container().await;
    prepare_mysql_database(port).await;

    let build_opts = || {
        mysql_async::OptsBuilder::default()
            .ip_or_hostname("127.0.0.1")
            .tcp_port(port)
            .user(Some("test"))
            .pass(Some("test"))
            .db_name(Some("test"))
    };

    // MySQL 8 advertises TLS with a self-signed cert; IfAvailable uses relaxed
    // verification, so the handshake should succeed — and must not panic.
    let mut conn = connect_with_ssl_mode(build_opts, SslMode::IfAvailable)
        .await
        .expect("IfAvailable should establish a TLS connection");

    // Prove the session is actually encrypted rather than a plaintext fallback.
    let row: Option<(String, String)> = "SHOW SESSION STATUS LIKE 'Ssl_cipher'"
        .first(&mut conn)
        .await
        .unwrap();
    let cipher = row.map(|(_, value)| value).unwrap_or_default();
    assert!(
        !cipher.is_empty(),
        "expected an encrypted TLS session, but Ssl_cipher was empty (plaintext)"
    );

    conn.disconnect().await.unwrap();
}

/// Regression test for the `tls12` feature: `mysql_async`'s `rustls-tls` alone
/// pulls rustls with its defaults off, leaving the client TLS 1.3-only, so
/// `Require` fails with a `ProtocolVersion` alert against a server restricted to
/// TLS 1.2 (MySQL 5.7 and hardened 8.x deployments).
///
/// Run with:
/// `cargo test -p drasi-source-mysql --test integration_test -- --ignored`
#[tokio::test]
#[ignore = "requires Docker: MySQL container"]
#[allow(clippy::unwrap_used)]
async fn test_require_connects_to_tls12_only_server() {
    use drasi_mysql_common::{connect_with_ssl_mode, SslMode};
    use mysql_async::prelude::Query;

    install_crypto_provider();
    let mysql_image = Mysql::default()
        .with_env_var("MYSQL_DATABASE", "test")
        .with_env_var("MYSQL_USER", "test")
        .with_env_var("MYSQL_PASSWORD", "test")
        .with_env_var("MYSQL_ROOT_PASSWORD", "root")
        .with_cmd(vec!["--tls-version=TLSv1.2"]);

    let container = start_mysql_fixture(
        mysql_image,
        "components/sources/mysql/tests/integration_test.rs",
    )
    .await
    .unwrap();
    let port = container.get_host_port_ipv4(3306).await.unwrap();

    let build_opts = || {
        mysql_async::OptsBuilder::default()
            .ip_or_hostname("127.0.0.1")
            .tcp_port(port)
            .user(Some("test"))
            .pass(Some("test"))
            .db_name(Some("test"))
    };

    let mut conn = connect_with_ssl_mode(build_opts, SslMode::Require)
        .await
        .expect("Require should negotiate TLS 1.2 against a TLS1.2-only server");

    let row: Option<(String, String)> = "SHOW SESSION STATUS LIKE 'Ssl_version'"
        .first(&mut conn)
        .await
        .unwrap();
    let version = row.map(|(_, value)| value).unwrap_or_default();
    assert_eq!(version, "TLSv1.2", "expected a negotiated TLS 1.2 session");

    conn.disconnect().await.unwrap();
}

fn row_resume_settings(
    position: Option<bytes::Bytes>,
    sequence: Option<u64>,
) -> SourceSubscriptionSettings {
    SourceSubscriptionSettings {
        source_id: drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000041")
            .expect("fixture UUID"),
        query_id: drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000042")
            .expect("fixture UUID"),
        enable_bootstrap: position.is_none(),
        nodes: ["items".to_string()].into_iter().collect(),
        relations: Default::default(),
        resume_from: position,
        resume_sequence: sequence,
        request_position_handle: false,
    }
}

async fn receive_native_changes(
    subscription: &mut drasi_lib::channels::SubscriptionResponse,
    count: usize,
) -> Vec<std::sync::Arc<drasi_lib::channels::SourceEventWrapper>> {
    let mut events = Vec::new();
    for _ in 0..count {
        let event = timeout(Duration::from_secs(20), subscription.receiver.recv())
            .await
            .expect("timed out receiving every row in the MySQL transaction")
            .expect("MySQL subscription closed unexpectedly");
        assert!(matches!(event.event, SourceEvent::Change(_)));
        events.push(event);
    }
    events
}

fn native_changed_ids(
    events: &[std::sync::Arc<drasi_lib::channels::SourceEventWrapper>],
) -> Vec<i64> {
    let mut ids: Vec<_> = events
        .iter()
        .map(|event| {
            let SourceEvent::Change(change) = &event.event else {
                panic!("expected a MySQL row change");
            };
            element_id_int(&change.get_reference().element_id).expect("integer item key")
        })
        .collect();
    ids.sort_unstable();
    ids
}

#[tokio::test]
#[ignore = "requires an owned MySQL testcontainer"]
async fn test_mysql_multi_row_transactions_and_partial_resume() {
    timeout(Duration::from_secs(240), async {
        let (_container, port) = setup_mysql_container().await;
        prepare_mysql_database(port).await;
        let mut conn = test_conn(port).await;
        let bootstrap = MySqlBootstrapProvider::builder()
            .with_host("127.0.0.1")
            .with_port(port)
            .with_database("test")
            .with_user("test")
            .with_password("test")
            .with_ssl_mode(SslMode::Disabled)
            .with_tables(vec!["items".to_string()])
            .build()
            .unwrap();
        let source = MySqlReplicationSource::builder(
            drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000041")
                .expect("fixture UUID"),
        )
        .with_host("127.0.0.1")
        .with_port(port)
        .with_database("test")
        .with_user("test")
        .with_password("test")
        .with_ssl_mode(SslMode::Disabled)
        .with_tables(vec!["items".to_string()])
        .with_bootstrap_provider(bootstrap)
        .build()
        .unwrap();
        let (updates, _status_rx) = tokio::sync::mpsc::channel(64);
        source
            .bind_runtime_context(drasi_lib::context::SourceRuntimeContext::new(
                "mysql-bulk-test",
                drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000041")
                    .expect("fixture UUID"),
                None,
                updates,
                None,
            ))
            .await;
        source.start().await.unwrap();
        let mut subscription = source
            .subscribe(row_resume_settings(None, None))
            .await
            .unwrap();
        let bootstrap_result = subscription
            .bootstrap_result_receiver
            .take()
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bootstrap_result.event_count, 0);
        assert!(bootstrap_result.source_position.is_some());

        conn.query_drop("START TRANSACTION").await.unwrap();
        conn.query_drop("INSERT INTO items (id, name, value) VALUES (99, 'rolled-back', 99)")
            .await
            .unwrap();
        conn.query_drop("ROLLBACK").await.unwrap();

        conn.query_drop(
            "INSERT INTO items (id, name, value) VALUES \
             (1, 'one', 10), (2, 'two', 20), (3, 'three', 30), (4, 'four', 40)",
        )
        .await
        .unwrap();
        let inserts = receive_native_changes(&mut subscription, 4).await;
        assert_eq!(native_changed_ids(&inserts), vec![1, 2, 3, 4]);
        for (offset, event) in inserts.iter().enumerate() {
            assert!(matches!(
                &event.event,
                SourceEvent::Change(SourceChange::Insert { .. })
            ));
            let position: serde_json::Value =
                serde_json::from_slice(event.source_position.as_ref().unwrap()).unwrap();
            if offset + 1 == inserts.len() {
                assert!(position.get("row_offset").is_none());
                assert!(position.get("transaction_start_position").is_none());
            } else {
                assert_eq!(position["row_offset"], offset as u64);
                assert!(
                    position["transaction_start_position"].as_u64().unwrap()
                        < position["binlog_position"].as_u64().unwrap()
                );
            }
            assert!(position["gtid_set"].as_str().is_some());
        }

        for checkpoint in [0, 1] {
            source.stop().await.unwrap();
            source.start().await.unwrap();
            let saved = &inserts[checkpoint];
            subscription = source
                .subscribe(row_resume_settings(
                    saved.source_position.clone(),
                    Some(saved.sequence),
                ))
                .await
                .unwrap();
            let remaining = receive_native_changes(&mut subscription, 3 - checkpoint).await;
            for (replayed, original) in remaining.iter().zip(&inserts[checkpoint + 1..]) {
                assert_eq!(replayed.source_position, original.source_position);
                assert!(replayed.sequence > saved.sequence);
            }
            assert!(
                timeout(Duration::from_millis(100), subscription.receiver.recv())
                    .await
                    .is_err(),
                "replay must not duplicate any already processed rows"
            );
        }

        source.stop().await.unwrap();
        source.start().await.unwrap();
        subscription = source
            .subscribe(row_resume_settings(
                inserts[3].source_position.clone(),
                Some(inserts[3].sequence),
            ))
            .await
            .unwrap();
        conn.query_drop("UPDATE items SET name = 'bulk-updated'")
            .await
            .unwrap();
        let updates = receive_native_changes(&mut subscription, 4).await;
        assert_eq!(native_changed_ids(&updates), vec![1, 2, 3, 4]);
        assert!(updates.iter().all(|event| matches!(
            event.event,
            SourceEvent::Change(SourceChange::Update { .. })
        )));

        conn.query_drop("START TRANSACTION").await.unwrap();
        conn.query_drop("UPDATE items SET name = 'first-statement' WHERE id IN (1, 2)")
            .await
            .unwrap();
        conn.query_drop("UPDATE items SET name = 'second-statement' WHERE id IN (3, 4)")
            .await
            .unwrap();
        conn.query_drop("COMMIT").await.unwrap();
        let statements = receive_native_changes(&mut subscription, 4).await;
        assert_eq!(native_changed_ids(&statements), vec![1, 2, 3, 4]);
        for (offset, event) in statements.iter().enumerate() {
            let position: serde_json::Value =
                serde_json::from_slice(event.source_position.as_ref().unwrap()).unwrap();
            if offset + 1 == statements.len() {
                assert!(position.get("row_offset").is_none());
                assert!(position.get("transaction_start_position").is_none());
            } else {
                assert_eq!(position["row_offset"], offset as u64);
            }
        }

        conn.query_drop("DELETE FROM items").await.unwrap();
        let deletes = receive_native_changes(&mut subscription, 4).await;
        assert_eq!(native_changed_ids(&deletes), vec![1, 2, 3, 4]);
        assert!(deletes.iter().all(|event| matches!(
            event.event,
            SourceEvent::Change(SourceChange::Delete { .. })
        )));
        let previous_position: serde_json::Value =
            serde_json::from_slice(deletes[3].source_position.as_ref().unwrap()).unwrap();

        let mut admin = Conn::new(
            mysql_async::OptsBuilder::default()
                .ip_or_hostname("127.0.0.1")
                .tcp_port(port)
                .user(Some("root"))
                .pass(Some("root"))
                .db_name(Some("test")),
        )
        .await
        .unwrap();
        admin.query_drop("FLUSH BINARY LOGS").await.unwrap();
        admin.disconnect().await.unwrap();
        conn.query_drop(
            "INSERT INTO items (id, name, value) VALUES (5, 'five', 50), (6, 'six', 60)",
        )
        .await
        .unwrap();
        let rotated = receive_native_changes(&mut subscription, 2).await;
        assert_eq!(native_changed_ids(&rotated), vec![5, 6]);
        let position: serde_json::Value =
            serde_json::from_slice(rotated[0].source_position.as_ref().unwrap()).unwrap();
        assert_ne!(position["binlog_file"], previous_position["binlog_file"]);

        source.stop().await.unwrap();
        source.start().await.unwrap();
        subscription = source
            .subscribe(row_resume_settings(
                rotated[0].source_position.clone(),
                Some(rotated[0].sequence),
            ))
            .await
            .unwrap();
        let remaining = receive_native_changes(&mut subscription, 1).await;
        assert_eq!(native_changed_ids(&remaining), vec![6]);
        assert_eq!(remaining[0].source_position, rotated[1].source_position);
        source.stop().await.unwrap();
        source.start().await.unwrap();
        subscription = source
            .subscribe(row_resume_settings(
                remaining[0].source_position.clone(),
                Some(remaining[0].sequence),
            ))
            .await
            .unwrap();
        conn.query_drop("INSERT INTO items (id, name, value) VALUES (7, 'seven', 70)")
            .await
            .unwrap();
        let next_transaction = receive_native_changes(&mut subscription, 1).await;
        assert_eq!(native_changed_ids(&next_transaction), vec![7]);
        let token: serde_json::Value =
            serde_json::from_slice(next_transaction[0].source_position.as_ref().unwrap()).unwrap();
        assert!(token.get("row_offset").is_none());
        assert!(token.get("transaction_start_position").is_none());
        assert!(token["gtid_set"].as_str().is_some());
        assert!(
            tokio::time::timeout(Duration::from_millis(250), subscription.receiver.recv())
                .await
                .is_err()
        );
        source.stop().await.unwrap();
        conn.disconnect().await.unwrap();
    })
    .await
    .expect("MySQL bulk transaction/replay test timed out");
}

#[tokio::test]
#[ignore = "requires an owned MySQL testcontainer"]
async fn test_mysql_rollback_preserves_only_nontransactional_rows_and_partial_resume() {
    timeout(Duration::from_secs(120), async {
        let (_container, port) = setup_mysql_container_with_gtid(false).await;
        prepare_mysql_database(port).await;
        let mut admin = Conn::new(
            mysql_async::OptsBuilder::default()
                .ip_or_hostname("127.0.0.1")
                .tcp_port(port)
                .user(Some("root"))
                .pass(Some("root"))
                .db_name(Some("test")),
        )
        .await
        .unwrap();
        admin
            .query_drop("ALTER TABLE items ENGINE=MyISAM")
            .await
            .unwrap();
        admin
            .query_drop("CREATE TABLE transactional_items (id INT PRIMARY KEY) ENGINE=InnoDB")
            .await
            .unwrap();
        let status: mysql_async::Row = admin
            .query_first("SHOW MASTER STATUS")
            .await
            .unwrap()
            .unwrap();
        let source = MySqlReplicationSource::builder(
            drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000041")
                .expect("fixture UUID"),
        )
        .with_host("127.0.0.1")
        .with_port(port)
        .with_database("test")
        .with_user("test")
        .with_password("test")
        .with_ssl_mode(SslMode::Disabled)
        .with_tables(vec!["items".to_string(), "transactional_items".to_string()])
        .with_start_position(StartPosition::FromPosition {
            file: status.get(0).unwrap(),
            position: status.get(1).unwrap(),
        })
        .build()
        .unwrap();
        let (updates, _status_rx) = tokio::sync::mpsc::channel(64);
        source
            .bind_runtime_context(drasi_lib::context::SourceRuntimeContext::new(
                "mysql-rollback-test",
                drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000041")
                    .expect("fixture UUID"),
                None,
                updates,
                None,
            ))
            .await;
        let settings = |position, sequence| {
            let mut settings = row_resume_settings(position, sequence);
            settings.enable_bootstrap = false;
            settings.nodes.insert("transactional_items".to_string());
            settings
        };
        source.start().await.unwrap();
        let mut subscription = source.subscribe(settings(None, None)).await.unwrap();
        let mut conn = test_conn(port).await;
        conn.query_drop("START TRANSACTION").await.unwrap();
        conn.query_drop("INSERT INTO transactional_items VALUES (99)")
            .await
            .unwrap();
        conn.query_drop(
            "INSERT INTO items (id, name, value) VALUES (1, 'one', 10), (2, 'two', 20)",
        )
        .await
        .unwrap();
        conn.query_drop("ROLLBACK").await.unwrap();
        assert_eq!(
            conn.query_first::<u64, _>("SELECT COUNT(*) FROM transactional_items")
                .await
                .unwrap(),
            Some(0)
        );
        assert_eq!(
            conn.query_first::<u64, _>("SELECT COUNT(*) FROM items")
                .await
                .unwrap(),
            Some(2)
        );
        let events = receive_native_changes(&mut subscription, 2).await;
        assert_eq!(native_changed_ids(&events), vec![1, 2]);
        for (offset, event) in events.iter().enumerate() {
            let token: serde_json::Value =
                serde_json::from_slice(event.source_position.as_ref().unwrap()).unwrap();
            if offset + 1 == events.len() {
                assert!(token.get("row_offset").is_none());
                assert!(token.get("transaction_start_position").is_none());
            } else {
                assert_eq!(token["row_offset"], offset as u64);
            }
            assert!(token["gtid_set"].is_null());
        }
        assert!(
            timeout(Duration::from_millis(100), subscription.receiver.recv())
                .await
                .is_err()
        );

        source.stop().await.unwrap();
        source.start().await.unwrap();
        subscription = source
            .subscribe(settings(
                events[0].source_position.clone(),
                Some(events[0].sequence),
            ))
            .await
            .unwrap();
        let remaining = receive_native_changes(&mut subscription, 1).await;
        assert_eq!(native_changed_ids(&remaining), vec![2]);
        assert_eq!(remaining[0].source_position, events[1].source_position);
        assert!(remaining[0].sequence > events[0].sequence);
        assert!(
            timeout(Duration::from_millis(100), subscription.receiver.recv())
                .await
                .is_err()
        );
        source.stop().await.unwrap();
        source.start().await.unwrap();
        subscription = source
            .subscribe(settings(
                remaining[0].source_position.clone(),
                Some(remaining[0].sequence),
            ))
            .await
            .unwrap();
        conn.query_drop("INSERT INTO items (id, name, value) VALUES (3, 'three', 30)")
            .await
            .unwrap();
        let next_transaction = receive_native_changes(&mut subscription, 1).await;
        assert_eq!(native_changed_ids(&next_transaction), vec![3]);
        let token: serde_json::Value =
            serde_json::from_slice(next_transaction[0].source_position.as_ref().unwrap()).unwrap();
        assert!(
            token.get("row_offset").is_none(),
            "single-row transactions finish at a boundary"
        );
        assert!(token.get("transaction_start_position").is_none());
        source.stop().await.unwrap();
        conn.disconnect().await.unwrap();
        admin.disconnect().await.unwrap();
    })
    .await
    .expect("MySQL rollback/replay test timed out");
}
