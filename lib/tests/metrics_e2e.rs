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

//! Integration tests for observability metrics.
//!
//! These tests verify that metrics structs are correctly incremented during
//! normal operation using DrasiLib's public API.

mod runtime_support;

use anyhow::{Context, Result};
use drasi_lib::application::{ApplicationSourceHandle, PropertyMapBuilder};
use drasi_lib::Query;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

/// A built-in application source named `name`, ready to add to an instance.
fn application_source(
    name: &str,
    id: &str,
) -> (
    drasi_lib::computation::v1::ComponentBatch,
    drasi_lib::application::ApplicationSourceHandle,
) {
    use drasi_lib::computation::v1::{ComponentBatch, ComponentId, StreamId};
    let id = ComponentId::try_new(id).expect("fixture UUID");
    let stream = StreamId::try_new(format!("{id}/out")).expect("source stream");
    let (source, handle) = drasi_lib::application::ApplicationSource::channel(
        name,
        ComponentBatch::GRAPH_ID,
        id,
        stream.clone(),
        std::num::NonZeroUsize::new(64).expect("capacity"),
    )
    .expect("application source");
    let output = source.output();
    let batch = ComponentBatch::builder()
        .source(
            drasi_core_types::ComponentName::try_new(name).expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(output, stream)
        .build()
        .expect("source batch");
    (batch, handle)
}

// ============================================================================
// Helper
// ============================================================================

async fn insert_person(
    handle: &ApplicationSourceHandle,
    id: &str,
    name: &str,
    age: i64,
) -> Result<()> {
    let props = PropertyMapBuilder::new()
        .with_string("name", name)
        .with_integer("age", age)
        .build();
    handle.send_node_insert(id, vec!["Person"], props).await
}

// ============================================================================
// Tests
// ============================================================================

async fn query_progress_tracks_commits_not_output_counts() -> Result<()> {
    use drasi_lib::computation::v1::SourceProgressKey;

    let (source, handle) =
        application_source("progress-source", "00000000-0000-0000-0000-000000000401");
    let query = Query::cypher(
        drasi_core_types::ComponentName::try_new("progress-query").expect("fixture component name"),
    )
    .query("MATCH (p:Person) RETURN p.name AS name")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("progress-source")
            .expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(true)
    .build()?;
    let waiting = Query::cypher(
        drasi_core_types::ComponentName::try_new("waiting-query").expect("fixture component name"),
    )
    .query("MATCH (p:Person) RETURN p.name AS name")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("missing-source").expect("fixture component name"),
    )
    .auto_start(true)
    .build()?;
    let core = runtime_support::builder()
        .with_allow_external_component_ids(true)
        .with_id("progress-test")
        .with_components(source)
        .with_query(query.clone())
        .with_query(waiting)
        .build()
        .await?;
    assert!(core.get_query_progress_metrics()?.is_empty());
    core.start().await?;
    let source_id = core
        .component_by_name(&drasi_lib::ComponentName::try_new("progress-source")?)?
        .id()
        .clone();
    let query_id = core
        .component_by_name(&drasi_lib::ComponentName::try_new("progress-query")?)?
        .id()
        .clone();
    let key = SourceProgressKey::Stream(drasi_lib::computation::v1::StreamId::try_new(format!(
        "{source_id}/out"
    ))?);
    let initial = core.get_query_progress_metrics()?;
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].query_id, query_id);
    assert!(initial[0].input_sequences.is_empty());
    assert_eq!(initial[0].output_sequence, 0);
    assert!(!initial[0].persistent);
    insert_person(&handle, "p1", "Alice", 30).await?;
    insert_person(&handle, "p2", "Bob", 25).await?;
    insert_person(&handle, "p3", "Charlie", 35).await?;
    handle
        .send_node_insert(
            "ignored",
            vec!["Ignored"],
            PropertyMapBuilder::new().build(),
        )
        .await?;
    let completed = timeout(Duration::from_secs(5), async {
        loop {
            let snapshots = core.get_query_progress_metrics()?;
            assert_eq!(snapshots.len(), 1);
            let snapshot = &snapshots[0];
            let input = snapshot.input_sequences.get(&key).copied().unwrap_or(0);
            assert!(snapshot.output_sequence >= input.min(3));
            if input == 4 {
                break Result::<_>::Ok(snapshot.clone());
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .with_context(|| {
        format!(
            "expected committed input 4; actual={:?}",
            core.get_query_progress_metrics()
        )
    })??;
    assert_eq!(completed.output_sequence, 3);
    assert_eq!(
        core.get_query_results_by_name(
            &drasi_core_types::ComponentName::try_new("progress-query")
                .expect("fixture component name")
        )
        .await?
        .len(),
        3
    );
    core.stop_query_by_name(
        &drasi_core_types::ComponentName::try_new("progress-query")
            .expect("fixture component name"),
    )
    .await?;
    assert!(core.get_query_progress_metrics()?.is_empty());
    let mut replacement = query;
    replacement.query = "MATCH (p:Person) RETURN p.name AS full_name".into();
    replacement.auto_start = false;
    core.remove_query_by_id(&query_id).await?;
    let replacement = core.add_query_with_handle(replacement).await?;
    replacement.wait_created().await?;
    assert_ne!(replacement.id(), &query_id);
    assert!(core.get_query_progress_metrics()?.is_empty());
    core.start_query_by_name(
        &drasi_core_types::ComponentName::try_new("progress-query")
            .expect("fixture component name"),
    )
    .await?;
    insert_person(&handle, "p4", "Dora", 40).await?;
    timeout(Duration::from_secs(5), async {
        loop {
            let snapshots = core.get_query_progress_metrics()?;
            if let Some(snapshot) = snapshots.first() {
                if snapshot.input_sequences.get(&key) == Some(&5) {
                    assert_ne!(
                        snapshot.component_generation,
                        completed.component_generation
                    );
                    assert_eq!(snapshot.output_sequence, 1);
                    break Result::<_>::Ok(());
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .with_context(|| {
        format!(
            "expected replacement input 5; actual={:?}",
            core.get_query_progress_metrics()
        )
    })??;
    core.shutdown().await?;
    assert!(core.get_query_progress_metrics().is_err());
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn query_progress_is_owned_on_current_thread() -> Result<()> {
    query_progress_tracks_commits_not_output_counts().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn query_progress_is_owned_on_multiple_threads() -> Result<()> {
    query_progress_tracks_commits_not_output_counts().await
}

/// Test: Query output metrics are updated after processing events.
#[tokio::test]
async fn query_output_metrics_updated_after_events() -> Result<()> {
    let (mock_source, handle) =
        application_source("test-source", "00000000-0000-0000-0000-000000000402");

    let query = Query::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (p:Person) RETURN p.name AS name, p.age AS age")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .with_outbox_capacity(100)
    .auto_start(true)
    .enable_bootstrap(false)
    .build()?;

    let core = Arc::new(
        runtime_support::builder()
            .with_allow_external_component_ids(true)
            .with_id("metrics-test")
            .with_components(mock_source)
            .with_query(query)
            .build()
            .await?,
    );

    core.start().await?;

    // Initially, metrics should show zero advances
    let initial = core
        .get_query_output_metrics_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await?;
    assert_eq!(initial.result_seq_advances, 0);

    // Insert some data
    insert_person(&handle, "p1", "Alice", 30).await?;
    insert_person(&handle, "p2", "Bob", 25).await?;
    insert_person(&handle, "p3", "Charlie", 35).await?;

    // Wait until the query has committed all three results.
    let q1 = drasi_core_types::ComponentName::try_new("q1").expect("fixture component name");
    timeout(Duration::from_secs(5), async {
        while core.get_query_results_by_name(&q1).await?.len() < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Result::<_>::Ok(())
    })
    .await
    .with_context(|| "expected 3 query results")??;

    // Metrics should now be updated
    let metrics = core
        .get_query_output_metrics_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await?;
    assert!(
        metrics.result_seq_advances >= 3,
        "Expected at least 3 sequence advances, got {}",
        metrics.result_seq_advances
    );
    assert!(
        metrics.live_results_count == 3,
        "Expected 3 live results, got {}",
        metrics.live_results_count
    );
    assert!(
        metrics.outbox_latest_seq >= 3,
        "Expected outbox latest seq >= 3, got {}",
        metrics.outbox_latest_seq
    );
    assert!(
        metrics.outer_transaction_duration_ns_last > 0,
        "Expected non-zero last transaction duration"
    );

    Ok(())
}

/// Test: Query output metrics returns ComponentNotFound for non-existent query.
#[tokio::test]
async fn query_output_metrics_error_for_nonexistent() -> Result<()> {
    let (mock_source, _handle) =
        application_source("test-source", "00000000-0000-0000-0000-000000000405");

    let query = Query::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (p:Person) RETURN p.name AS name")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .auto_start(true)
    .enable_bootstrap(false)
    .build()?;

    let core = Arc::new(
        runtime_support::builder()
            .with_allow_external_component_ids(true)
            .with_id("no-metrics-test")
            .with_components(mock_source)
            .with_query(query)
            .build()
            .await?,
    );

    core.start().await?;

    let result = core
        .get_query_output_metrics_by_name(
            &drasi_core_types::ComponentName::try_new("nonexistent")
                .expect("fixture component name"),
        )
        .await;
    assert!(result.is_err(), "Expected error for non-existent query");

    Ok(())
}

/// Test: Reaction metrics returns ComponentNotFound for non-existent reaction.
#[tokio::test]
async fn reaction_metrics_error_for_nonexistent() -> Result<()> {
    let (mock_source, _handle) =
        application_source("test-source", "00000000-0000-0000-0000-000000000406");

    let query = Query::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (p:Person) RETURN p.name AS name")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .auto_start(true)
    .enable_bootstrap(false)
    .build()?;

    let core = Arc::new(
        runtime_support::builder()
            .with_allow_external_component_ids(true)
            .with_id("reaction-not-found-test")
            .with_components(mock_source)
            .with_query(query)
            .build()
            .await?,
    );

    core.start().await?;

    let result = core
        .get_reaction_metrics_by_name(
            &drasi_core_types::ComponentName::try_new("nonexistent")
                .expect("fixture component name"),
        )
        .await;
    assert!(result.is_err(), "Expected error for non-existent reaction");

    Ok(())
}
