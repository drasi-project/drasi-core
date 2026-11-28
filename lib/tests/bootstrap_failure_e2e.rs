// Copyright 2026 The Drasi Authors.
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

//! Integration tests for query bootstrap gating and failure handling.
//!
//! Verifies that a pending bootstrap gates status and snapshots, and that failed
//! queries report `Error` and can be stopped, recreated
//! and removed through both the query runtime and managed lifecycle APIs.

mod runtime_support;

use anyhow::Result;
use async_trait::async_trait;
use drasi_lib::channels::ComponentStatus;
use drasi_lib::computation::v1::{
    ComponentId, ComponentLifecycle, ComputationBootstrapProvider, ComputationBootstrapSnapshot,
    Endpoint, FailureDisposition, FailurePhase, PortId,
};
use drasi_lib::{DrasiLib, Query};
use std::sync::Arc;
use std::time::Duration;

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

const SOURCE_ID: &str = "00000000-0000-0000-0000-000000000394";

/// A query bootstrap provider that always fails.
struct FailingBootstrapProvider;

#[async_trait]
impl ComputationBootstrapProvider for FailingBootstrapProvider {
    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        Err(anyhow::anyhow!("simulated bootstrap failure"))
    }
}

/// Wait on actual lifecycle publications, with a bounded failure deadline.
async fn wait_for_query_status(
    core: &DrasiLib,
    query_id: &drasi_core_types::ComponentName,
    expected: ComponentStatus,
) -> Result<ComponentStatus> {
    let mut events = core.subscribe_all_component_events();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = core.get_query_status_by_name(query_id).await?;
            if status == expected {
                return Ok(status);
            }
            match events.recv().await {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(error) => return Err(error.into()),
            }
        }
    })
    .await?
}

async fn core_with_failed_bootstrap_query() -> Result<DrasiLib> {
    let (source, _handle) = application_source("test-source", SOURCE_ID);
    let core = runtime_support::builder()
        .with_allow_external_component_ids(true)
        .with_id("bootstrap-failure-test")
        .with_components(source)
        .build()
        .await?;
    let query_id = ComponentId::generate();
    let query = Query::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (p:Person) RETURN p.name AS name")
    .from_input_by_id(ComponentId::try_new(SOURCE_ID)?)
    .auto_start(true)
    .build()?
    .with_assigned_id(query_id.clone());
    let pipeline = core
        .computation_pipeline()?
        .native_source(Endpoint::new(
            ComponentId::try_new(SOURCE_ID)?,
            PortId::try_new("out")?,
        ))?
        .query_bootstrap(&query_id, Arc::new(FailingBootstrapProvider))?
        .query(query);
    core.add_components(pipeline.build()?).await?;

    if let Err(error) = core.start().await {
        anyhow::ensure!(
            error
                .downcast_ref::<drasi_lib::error::PartialStartError>()
                .is_some(),
            "unexpected startup failure: {error:#}"
        );
    }

    let status = wait_for_query_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        ComponentStatus::Error,
    )
    .await?;

    assert_eq!(
        status,
        ComponentStatus::Error,
        "Query should transition to Error state when bootstrap fails, got {status:?}"
    );
    let failed = core
        .component_by_name(&drasi_lib::ComponentName::try_new("q1")?)?
        .observed()?;
    anyhow::ensure!(
        failed.failure.as_ref().is_some_and(|failure| {
            format!("{:#}", failure.cause).contains("simulated bootstrap failure")
        }),
        "expected the configured bootstrap failure, got {failed:?}"
    );
    Ok(core)
}

/// When the bootstrap provider fails, the query should end up in the Error state.
#[tokio::test]
async fn query_enters_error_state_when_bootstrap_fails() -> Result<()> {
    let core = core_with_failed_bootstrap_query().await?;
    let query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(query.status().await, ComponentStatus::Error);
    query.stop().await?;
    assert_eq!(query.status().await, ComponentStatus::Stopped);
    query.stop().await?;
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            ComponentStatus::Stopped
        )
        .await?,
        ComponentStatus::Stopped
    );
    let repeated_stop = core
        .stop_query_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await
        .unwrap_err();
    assert!(repeated_stop.to_string().contains("already stopped"));
    core.shutdown().await?;

    Ok(())
}

#[tokio::test]
async fn recreating_a_failed_query_does_not_restart_it() -> Result<()> {
    let core = core_with_failed_bootstrap_query().await?;
    let old_query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    let mut config = old_query.get_config().clone().into_authoring();
    config.query = "MATCH (p:Person) RETURN p".to_string();
    config.enable_bootstrap = false;
    config.id = None;
    config.auto_start = false;

    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .await?;
    let replacement = core.add_query_with_handle(config.clone()).await?;
    replacement.wait_created().await?;
    assert_eq!(old_query.status().await, ComponentStatus::Stopped);
    let new_query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    assert!(!Arc::ptr_eq(&old_query, &new_query));
    assert_eq!(new_query.get_config().query, config.query);
    assert_eq!(new_query.status().await, ComponentStatus::Added);
    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Added
    );
    let observed = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )?
        .observed()?;
    assert_eq!(observed.lifecycle, ComponentLifecycle::Stopped);
    assert!(!observed.started);

    core.start_query_by_name(
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .await?;
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            ComponentStatus::Running
        )
        .await?,
        ComponentStatus::Running
    );
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn removing_a_failed_query_removes_its_instance() -> Result<()> {
    let core = core_with_failed_bootstrap_query().await?;
    let query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .await?;
    assert_eq!(query.status().await, ComponentStatus::Stopped);
    assert!(core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name")
        )
        .await
        .is_err());
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn instance_stop_stops_a_query_whose_bootstrap_failed() -> Result<()> {
    stop_all_stops_a_query_whose_bootstrap_failed(false).await
}

#[tokio::test]
#[ignore = "gap: QueryManager::stop_all leaves a query whose bootstrap failed in Error"]
async fn query_manager_stop_all_stops_a_query_whose_bootstrap_failed() -> Result<()> {
    stop_all_stops_a_query_whose_bootstrap_failed(true).await
}

async fn stop_all_stops_a_query_whose_bootstrap_failed(manager_only: bool) -> Result<()> {
    let core = core_with_failed_bootstrap_query().await?;
    let query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    if manager_only {
        core.query_manager().stop_all().await?;
    } else {
        core.stop().await?;
    }
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            ComponentStatus::Stopped
        )
        .await?,
        ComponentStatus::Stopped
    );
    assert_eq!(query.status().await, ComponentStatus::Stopped);
    if manager_only {
        core.stop().await?;
    }
    core.shutdown().await?;
    Ok(())
}

async fn core_with_conflicting_query() -> Result<DrasiLib> {
    let (source_a, _handle_a) =
        application_source("source-a", "00000000-0000-0000-0000-000000000391");
    let (source_b, _handle_b) =
        application_source("source-b", "00000000-0000-0000-0000-000000000392");
    let mut query = Query::cypher(
        drasi_core_types::ComponentName::try_new("conflicting-query")
            .expect("fixture component name"),
    )
    .query("MATCH (n:Sensor) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("source-a").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("source-b").expect("fixture component name"),
    )
    .auto_start(false)
    .build()?;
    for subscription in &mut query.inputs {
        subscription.nodes = vec!["Sensor".to_string()];
    }
    let core = runtime_support::builder()
        .with_allow_external_component_ids(true)
        .with_components(source_a)
        .with_components(source_b)
        .with_query(query)
        .build()
        .await?;
    core.start().await?;

    let error = core
        .start_query_by_name(
            &drasi_core_types::ComponentName::try_new("conflicting-query")
                .expect("fixture component name"),
        )
        .await
        .expect_err("per-input label selection must fail startup");
    assert!(
        error
            .to_string()
            .contains("query input label selection belongs in the graph"),
        "expected the duplicate-label startup failure, got {error}"
    );
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("conflicting-query")
                .expect("fixture component name"),
            ComponentStatus::Error
        )
        .await?,
        ComponentStatus::Error
    );
    Ok(core)
}

fn assert_invalid_query_has_stopped_without_hiding_its_error(core: &DrasiLib) -> Result<()> {
    let state = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("conflicting-query")
                .expect("fixture component name"),
        )?
        .observed()?;
    assert_eq!(state.lifecycle, ComponentLifecycle::Stopped);
    assert!(!state.started);
    let failure = state
        .failure
        .as_ref()
        .expect("invalid definition remains visible");
    assert_eq!(failure.phase, FailurePhase::Creation);
    assert_eq!(failure.disposition, FailureDisposition::Terminal);
    Ok(())
}

#[tokio::test]
async fn query_runtime_stop_after_duplicate_label_failure() -> Result<()> {
    let core = core_with_conflicting_query().await?;
    let query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("conflicting-query")
                .expect("fixture component name"),
        )
        .await
        .map_err(anyhow::Error::msg)?;
    assert_eq!(query.status().await, ComponentStatus::Error);

    query.stop().await?;
    assert_invalid_query_has_stopped_without_hiding_its_error(&core)?;
    assert_eq!(query.status().await, ComponentStatus::Error);
    query.stop().await?;
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("conflicting-query")
                .expect("fixture component name"),
            ComponentStatus::Error
        )
        .await?,
        ComponentStatus::Error
    );
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn managed_query_stop_after_duplicate_label_failure() -> Result<()> {
    let core = core_with_conflicting_query().await?;

    for _ in 0..2 {
        core.stop_query_by_name(
            &drasi_core_types::ComponentName::try_new("conflicting-query")
                .expect("fixture component name"),
        )
        .await?;
        assert_invalid_query_has_stopped_without_hiding_its_error(&core)?;
        assert_eq!(
            wait_for_query_status(
                &core,
                &drasi_core_types::ComponentName::try_new("conflicting-query")
                    .expect("fixture component name"),
                ComponentStatus::Error
            )
            .await?,
            ComponentStatus::Error
        );
        let error = core
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("conflicting-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("query input label selection belongs in the graph"));
        assert_eq!(
            wait_for_query_status(
                &core,
                &drasi_core_types::ComponentName::try_new("conflicting-query")
                    .expect("fixture component name"),
                ComponentStatus::Error
            )
            .await?,
            ComponentStatus::Error
        );
    }
    core.stop_query_by_name(
        &drasi_core_types::ComponentName::try_new("conflicting-query")
            .expect("fixture component name"),
    )
    .await?;
    assert_invalid_query_has_stopped_without_hiding_its_error(&core)?;
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("conflicting-query")
                .expect("fixture component name"),
            ComponentStatus::Error
        )
        .await?,
        ComponentStatus::Error
    );
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn query_runtime_stop_preserves_successful_restart() -> Result<()> {
    let (source, _handle) =
        application_source("test-source", "00000000-0000-0000-0000-000000000393");
    let core = runtime_support::builder()
        .with_allow_external_component_ids(true)
        .with_components(source)
        .with_query(
            Query::cypher(
                drasi_core_types::ComponentName::try_new("restart-query")
                    .expect("fixture component name"),
            )
            .query("MATCH (n:Sensor) RETURN n")
            .from_input_by_name(
                drasi_core_types::ComponentName::try_new("test-source")
                    .expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .auto_start(false)
            .build()?,
        )
        .build()
        .await?;
    core.start().await?;
    let query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("restart-query")
                .expect("fixture component name"),
        )
        .await
        .map_err(anyhow::Error::msg)?;

    for _ in 0..2 {
        core.start_query_by_name(
            &drasi_core_types::ComponentName::try_new("restart-query")
                .expect("fixture component name"),
        )
        .await?;
        assert_eq!(
            wait_for_query_status(
                &core,
                &drasi_core_types::ComponentName::try_new("restart-query")
                    .expect("fixture component name"),
                ComponentStatus::Running
            )
            .await?,
            ComponentStatus::Running
        );
        query.stop().await?;
        query.stop().await?;
        assert_eq!(query.status().await, ComponentStatus::Stopped);
        assert_eq!(
            wait_for_query_status(
                &core,
                &drasi_core_types::ComponentName::try_new("restart-query")
                    .expect("fixture component name"),
                ComponentStatus::Stopped
            )
            .await?,
            ComponentStatus::Stopped
        );
    }
    core.stop().await?;
    Ok(())
}

/// A query bootstrap provider that serves `rows` only after `release`.
struct GatedBootstrapProvider {
    release: Arc<tokio::sync::Notify>,
    rows: drasi_lib::application::ApplicationBootstrapProvider,
}

#[async_trait]
impl ComputationBootstrapProvider for GatedBootstrapProvider {
    async fn snapshot(&self) -> Result<ComputationBootstrapSnapshot> {
        self.release.notified().await;
        self.rows.snapshot().await
    }
}

const GATED_SOURCE_ID: &str = "00000000-0000-0000-0000-000000000395";

/// A started instance with query `gated` whose bootstrap of one `Person`
/// row waits for the returned gate.
async fn core_with_gated_bootstrap_query() -> Result<(DrasiLib, Arc<tokio::sync::Notify>)> {
    use drasi_core::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };
    let (source, _handle) = application_source("gated-source", GATED_SOURCE_ID);
    let core = runtime_support::builder()
        .with_allow_external_component_ids(true)
        .with_id("bootstrap-gate-test")
        .with_components(source)
        .build()
        .await?;
    core.start().await?;
    let row = SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(GATED_SOURCE_ID, "alice"),
                labels: vec!["Person".into()].into(),
                effective_from: 1,
            },
            properties: ElementPropertyMap::from(serde_json::json!({"name": "Alice"})),
        },
    };
    let release = Arc::new(tokio::sync::Notify::new());
    let provider = GatedBootstrapProvider {
        release: release.clone(),
        rows: drasi_lib::application::ApplicationBootstrapProvider::with_shared_data(Arc::new(
            tokio::sync::RwLock::new(vec![row]),
        )),
    };
    let query_id = ComponentId::generate();
    let query = Query::cypher(
        drasi_core_types::ComponentName::try_new("gated").expect("fixture component name"),
    )
    .query("MATCH (p:Person) RETURN p.name AS name")
    .from_input_by_id(ComponentId::try_new(GATED_SOURCE_ID)?)
    .auto_start(true)
    .build()?
    .with_assigned_id(query_id.clone());
    let pipeline = core
        .computation_pipeline()?
        .native_source(Endpoint::new(
            ComponentId::try_new(GATED_SOURCE_ID)?,
            PortId::try_new("out")?,
        ))?
        .query_bootstrap(&query_id, Arc::new(provider))?
        .query(query);
    core.add_components(pipeline.build()?).await?;
    Ok((core, release))
}

fn gated() -> drasi_core_types::ComponentName {
    drasi_core_types::ComponentName::try_new("gated").expect("fixture component name")
}

#[tokio::test]
async fn a_pending_bootstrap_delays_running_status() -> Result<()> {
    let (core, release) = core_with_gated_bootstrap_query().await?;
    let handle = core.component_by_name(&gated())?;
    assert!(
        tokio::time::timeout(Duration::from_millis(200), handle.wait_started())
            .await
            .is_err(),
        "the query must not start before its bootstrap completes"
    );
    assert_ne!(
        core.get_query_status_by_name(&gated()).await?,
        ComponentStatus::Running
    );
    release.notify_one();
    wait_for_query_status(&core, &gated(), ComponentStatus::Running).await?;
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn bootstrap_rows_reach_the_snapshot_but_not_the_outbox() -> Result<()> {
    let (core, release) = core_with_gated_bootstrap_query().await?;
    release.notify_one();
    wait_for_query_status(&core, &gated(), ComponentStatus::Running).await?;
    let query = core
        .query_manager()
        .get_query_instance_by_name(&gated())
        .await?;
    let snapshot = query.fetch_snapshot().await?;
    assert_eq!(snapshot.as_of_sequence, 0);
    let rows: Vec<_> = futures::StreamExt::collect(snapshot.stream_keyed()).await;
    assert_eq!(
        rows.into_iter().map(|(_, row)| row).collect::<Vec<_>>(),
        vec![serde_json::json!({"name": "Alice"})]
    );
    let outbox = query.fetch_outbox(0).await?;
    assert!(outbox.results.is_empty(), "{:?}", outbox.results);
    assert_eq!(outbox.latest_sequence, 0);
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_snapshot_is_not_served_before_the_bootstrap_completes() -> Result<()> {
    let (core, release) = core_with_gated_bootstrap_query().await?;
    let query = core
        .query_manager()
        .get_query_instance_by_name(&gated())
        .await?;
    let early = tokio::time::timeout(Duration::from_secs(5), query.fetch_snapshot()).await?;
    assert!(
        matches!(
            early,
            Err(drasi_lib::queries::FetchError::NotRunning { .. })
        ),
        "a partial snapshot must not be served during bootstrap: {:?}",
        early.map(|snapshot| snapshot.as_of_sequence)
    );
    release.notify_one();
    wait_for_query_status(&core, &gated(), ComponentStatus::Running).await?;
    assert!(query.fetch_snapshot().await.is_ok());
    core.shutdown().await?;
    Ok(())
}
