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

#![allow(clippy::unwrap_used)]

use std::collections::HashSet;
use std::time::Duration;

use drasi_bootstrap_sqlite::{SqliteBootstrapProvider, TableKeyConfig as BootstrapTableKeyConfig};
use drasi_core::models::{Element, ElementValue, SourceChange};
use drasi_lib::channels::SourceEvent;
use drasi_lib::config::SourceSubscriptionSettings;
use drasi_lib::Source;
use drasi_source_sqlite::{SqliteSource, TableKeyConfig};
use tempfile::TempDir;
use tokio::time::sleep;

#[tokio::test]
async fn sqlite_bootstrap_loads_existing_rows() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("bootstrap.db");

    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE sensors(id INTEGER PRIMARY KEY, name TEXT, temp REAL);
            INSERT INTO sensors(id, name, temp) VALUES (1, 'bootstrap-sensor', 29.0);
            "#,
        )
        .unwrap();
    }

    let bootstrap_provider = SqliteBootstrapProvider::builder()
        .with_path(db_path.to_string_lossy().to_string())
        .with_tables(vec!["sensors".to_string()])
        .with_table_keys(vec![BootstrapTableKeyConfig {
            table: "sensors".to_string(),
            key_columns: vec!["id".to_string()],
        }])
        .build();

    let source = SqliteSource::builder(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000165")
            .expect("fixture UUID"),
    )
    .with_path(db_path.to_string_lossy().to_string())
    .with_table_keys(vec![TableKeyConfig {
        table: "sensors".to_string(),
        key_columns: vec!["id".to_string()],
    }])
    .with_bootstrap_provider(bootstrap_provider)
    .build()
    .unwrap();

    let settings = SourceSubscriptionSettings {
        source_id: drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000165")
            .expect("fixture UUID"),
        enable_bootstrap: true,
        query_id: drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000166")
            .expect("fixture UUID"),
        nodes: HashSet::from(["sensors".to_string()]),
        relations: HashSet::new(),
        resume_from: None,
        resume_sequence: None,
        request_position_handle: false,
    };

    let (update_tx, _update_rx) = tokio::sync::mpsc::channel(16);
    source
        .bind_runtime_context(drasi_lib::context::SourceRuntimeContext::new(
            "sqlite-bootstrap-core",
            source.id().clone(),
            None,
            update_tx,
            None,
        ))
        .await;
    let response = source.subscribe(settings).await.unwrap();
    let mut bootstrap_rx = response
        .bootstrap_receiver
        .expect("missing bootstrap receiver");
    let bootstrap_event = tokio::time::timeout(Duration::from_secs(2), bootstrap_rx.recv())
        .await
        .expect("timed out waiting for bootstrap event")
        .expect("bootstrap channel closed");

    assert_eq!(
        bootstrap_event.source_id,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000165")
            .expect("fixture UUID")
    );
    match bootstrap_event.change {
        SourceChange::Insert {
            element: Element::Node { properties, .. },
        } => match properties.get("name") {
            Some(ElementValue::String(value)) => assert_eq!(value.as_ref(), "bootstrap-sensor"),
            other => panic!("unexpected name value: {other:?}"),
        },
        other => panic!("unexpected bootstrap change: {other:?}"),
    }
    source.stop().await.unwrap();
}

/// Every change the SQLite CDC background task emits must carry a
/// framework-assigned, strictly increasing `sequence` (issue #828). The SQLite
/// source has no durability, so before migrating from the unstamped
/// `dispatch_from_task` helper to `dispatch_event`, these events had
/// `sequence = None`. This subscribes directly to the source's change stream
/// and asserts the sequences are stamped and monotonic.
#[tokio::test]
async fn sqlite_emitted_changes_have_monotonic_sequence() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("sequence.db");

    let source = SqliteSource::builder(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000169")
            .expect("fixture UUID"),
    )
    .with_path(db_path.to_string_lossy().to_string())
    .with_table_keys(vec![TableKeyConfig {
        table: "items".to_string(),
        key_columns: vec!["id".to_string()],
    }])
    .build()
    .unwrap();
    let handle = source.handle();

    source.start().await.unwrap();
    sleep(Duration::from_millis(100)).await;

    // Subscribe for live change events (no bootstrap).
    let settings = SourceSubscriptionSettings {
        source_id: drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000169")
            .expect("fixture UUID"),
        enable_bootstrap: false,
        query_id: drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000016a")
            .expect("fixture UUID"),
        nodes: HashSet::from(["items".to_string()]),
        relations: HashSet::new(),
        resume_from: None,
        resume_sequence: None,
        request_position_handle: false,
    };
    let response = source.subscribe(settings).await.unwrap();
    let mut rx = response.receiver;

    handle
        .execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT);")
        .await
        .unwrap();
    let insert_count = 5u64;
    for i in 1..=insert_count {
        handle
            .execute(&format!(
                "INSERT INTO items(id, name) VALUES ({i}, 'item-{i}')"
            ))
            .await
            .unwrap();
    }

    // Collect the emitted change events and assert every one carries a
    // strictly increasing framework sequence.
    let mut sequences = Vec::new();
    while (sequences.len() as u64) < insert_count {
        let event = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("timed out waiting for change event")
            .expect("change stream closed unexpectedly");
        // Only count data changes (skip any control events).
        if matches!(event.event, SourceEvent::Change(_)) {
            sequences.push(event.sequence);
        }
    }

    source.stop().await.unwrap();

    // Sequences must be present, unique, and strictly increasing.
    for pair in sequences.windows(2) {
        assert!(
            pair[1] > pair[0],
            "sequences must be strictly increasing, got {sequences:?}"
        );
    }
}
