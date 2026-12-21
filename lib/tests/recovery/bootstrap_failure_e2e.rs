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

use crate::support::results;
use crate::support::runtime as runtime_support;
use drasi_lib::definition::GraphDefinition;
use drasi_lib::management::Request;
use drasi_lib::test_support::BuildWithQueries as _;

use anyhow::Result;
use async_trait::async_trait;
use drasi_lib::graph::LifecycleState;
use drasi_lib::graph::{
    BootstrapSnapshot, ComponentId, ComponentLifecycle, Endpoint, FailureDisposition, FailurePhase,
    PortId, SubscriberBootstrapProvider,
};
use drasi_lib::{DrasiLib, Query};
// The query form: these queries take an application bootstrap provider, or a
// per-input label selection, which only a graph built directly can have.
use drasi_lib::builder::QueryConfigBuilder;
use std::sync::Arc;
use std::time::Duration;

/// A built-in application source named `name`, ready to add to an instance.
fn application_source(
    name: &str,
    id: &str,
) -> (
    drasi_lib::graph::ComponentBatch,
    drasi_lib::application::ApplicationSourceHandle,
) {
    use drasi_lib::graph::{ComponentBatch, ComponentId, StreamId};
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
impl SubscriberBootstrapProvider for FailingBootstrapProvider {
    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        Err(anyhow::anyhow!("simulated bootstrap failure"))
    }
}

/// Wait on actual lifecycle publications, with a bounded failure deadline.
async fn wait_for_query_status(
    core: &DrasiLib,
    query_id: &drasi_core_types::ComponentName,
    expected: LifecycleState,
) -> Result<LifecycleState> {
    crate::support::wait_state(core, query_id.as_str(), &[expected], Duration::from_secs(5)).await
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
    let query = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (p:Person) RETURN p.name AS name")
    .with_input_by_id(ComponentId::try_new(SOURCE_ID)?)
    .auto_start(true)
    .build()
    .with_assigned_id(query_id.clone());
    let pipeline = core
        .pipeline()?
        .graph_source(Endpoint::new(
            ComponentId::try_new(SOURCE_ID)?,
            PortId::try_new("out")?,
        ))?
        .query_bootstrap(&query_id, Arc::new(FailingBootstrapProvider))?
        .query(query);
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(pipeline.build()?)
        .await?;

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
        LifecycleState::Failed,
    )
    .await?;

    assert_eq!(
        status,
        LifecycleState::Failed,
        "Query should transition to Error state when bootstrap fails, got {status:?}"
    );
    let failed = core
        .graph_control()?
        .component_handle_by_name(&drasi_lib::ComponentName::try_new("q1")?)?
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
    let name = drasi_core_types::ComponentName::try_new("q1").expect("fixture component name");
    assert_eq!(
        core.component(name.as_str()).await?.state,
        LifecycleState::Failed
    );
    core.stop_component(name.as_str()).await?;
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            LifecycleState::Stopped
        )
        .await?,
        LifecycleState::Stopped
    );
    let repeated_stop = core.stop_component("q1").await.unwrap_err();
    assert!(repeated_stop.to_string().contains("already stopped"));
    core.shutdown().await.result?;

    Ok(())
}

#[tokio::test]
async fn recreating_a_failed_query_does_not_restart_it() -> Result<()> {
    let core = core_with_failed_bootstrap_query().await?;
    let query = "MATCH (p:Person) RETURN p";

    crate::support::remove(&core, "q1").await?;
    let added = core
        .add_continuous_model(
            "q1",
            Query::cypher(query)
                .input("test-source")
                .bootstrap(false)
                .auto_start(false),
        )
        .await?;
    let replacement = crate::support::settled_handle(&core, added.revision(), "q1").await?;
    replacement.wait_created().await?;
    assert_eq!(
        core.component_entry("q1")?
            .1
            .config
            .as_ref()
            .and_then(|config| config.get("query"))
            .and_then(serde_json::Value::as_str),
        Some(query)
    );
    assert_eq!(core.component("q1").await?.state, LifecycleState::Stopped);
    let observed = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        )?
        .observed()?;
    assert_eq!(observed.lifecycle, ComponentLifecycle::Stopped);
    assert!(!observed.started);

    core.start_component("q1").await?;
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            LifecycleState::Running
        )
        .await?,
        LifecycleState::Running
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn removing_a_failed_query_removes_its_instance() -> Result<()> {
    let core = core_with_failed_bootstrap_query().await?;
    crate::support::remove(&core, "q1").await?;
    assert!(core.component("q1").await.is_err());
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn instance_stop_stops_a_query_whose_bootstrap_failed() -> Result<()> {
    let core = core_with_failed_bootstrap_query().await?;
    core.stop().await?;
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            LifecycleState::Stopped
        )
        .await?,
        LifecycleState::Stopped
    );
    core.shutdown().await.result?;
    Ok(())
}

async fn core_with_conflicting_query() -> Result<DrasiLib> {
    let (source_a, _handle_a) =
        application_source("source-a", "00000000-0000-0000-0000-000000000391");
    let (source_b, _handle_b) =
        application_source("source-b", "00000000-0000-0000-0000-000000000392");
    let mut query = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("conflicting-query")
            .expect("fixture component name"),
    )
    .query("MATCH (n:Sensor) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("source-a").expect("fixture component name"),
    )
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("source-b").expect("fixture component name"),
    )
    .auto_start(false)
    .build();
    for subscription in &mut query.inputs {
        subscription.nodes = vec!["Sensor".to_string()];
    }
    let core = runtime_support::builder()
        .with_allow_external_component_ids(true)
        .with_components(source_a)
        .with_components(source_b)
        .build_with_queries([query])
        .await?;
    core.start().await?;

    let error = core
        .start_component("conflicting-query")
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
            LifecycleState::CreationFailed
        )
        .await?,
        LifecycleState::CreationFailed
    );
    Ok(core)
}

fn assert_invalid_query_has_stopped_without_hiding_its_error(core: &DrasiLib) -> Result<()> {
    let state = core
        .graph_control()?
        .component_handle_by_name(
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
async fn managed_query_stop_after_duplicate_label_failure() -> Result<()> {
    let core = core_with_conflicting_query().await?;

    for _ in 0..2 {
        // After a failed creation a stop is not valid: the request there is a
        // retry.
        let refused = core.stop_component("conflicting-query").await.unwrap_err();
        assert!(
            matches!(
                refused,
                drasi_lib::DrasiError::RequestRefused {
                    fix: drasi_lib::status::Fix::Retry,
                    ..
                }
            ),
            "{refused:?}"
        );
        assert_invalid_query_has_stopped_without_hiding_its_error(&core)?;
        assert_eq!(
            wait_for_query_status(
                &core,
                &drasi_core_types::ComponentName::try_new("conflicting-query")
                    .expect("fixture component name"),
                LifecycleState::CreationFailed
            )
            .await?,
            LifecycleState::CreationFailed
        );
        let error = core.start_component("conflicting-query").await.unwrap_err();
        assert!(error
            .to_string()
            .contains("query input label selection belongs in the graph"));
        assert_eq!(
            wait_for_query_status(
                &core,
                &drasi_core_types::ComponentName::try_new("conflicting-query")
                    .expect("fixture component name"),
                LifecycleState::CreationFailed
            )
            .await?,
            LifecycleState::CreationFailed
        );
    }
    assert!(core.stop_component("conflicting-query").await.is_err());
    assert_invalid_query_has_stopped_without_hiding_its_error(&core)?;
    assert_eq!(
        wait_for_query_status(
            &core,
            &drasi_core_types::ComponentName::try_new("conflicting-query")
                .expect("fixture component name"),
            LifecycleState::CreationFailed
        )
        .await?,
        LifecycleState::CreationFailed
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn query_runtime_stop_preserves_successful_restart() -> Result<()> {
    let application = crate::support::definition::Application::default();
    let core = application
        .source(
            crate::support::definition::builder(
                r#"
version: 1
sources:
  test-source: {kind: drasi.source/application}
continuousModels:
  restart-query:
    kind: drasi.continuous-model/query
    autoStart: false
    bootstrap: none
    inputs: [test-source]
    config: {query: "MATCH (n:Sensor) RETURN n"}
"#,
            ),
            "test-source",
        )
        .build()
        .await?;
    core.start().await?;

    for _ in 0..2 {
        core.start_component("restart-query").await?;
        assert_eq!(
            wait_for_query_status(
                &core,
                &drasi_core_types::ComponentName::try_new("restart-query")
                    .expect("fixture component name"),
                LifecycleState::Running
            )
            .await?,
            LifecycleState::Running
        );
        core.stop_component("restart-query").await?;
        assert_eq!(
            wait_for_query_status(
                &core,
                &drasi_core_types::ComponentName::try_new("restart-query")
                    .expect("fixture component name"),
                LifecycleState::Stopped
            )
            .await?,
            LifecycleState::Stopped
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
impl SubscriberBootstrapProvider for GatedBootstrapProvider {
    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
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
    let query = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("gated").expect("fixture component name"),
    )
    .query("MATCH (p:Person) RETURN p.name AS name")
    .with_input_by_id(ComponentId::try_new(GATED_SOURCE_ID)?)
    .auto_start(true)
    .build()
    .with_assigned_id(query_id.clone());
    let pipeline = core
        .pipeline()?
        .graph_source(Endpoint::new(
            ComponentId::try_new(GATED_SOURCE_ID)?,
            PortId::try_new("out")?,
        ))?
        .query_bootstrap(&query_id, Arc::new(provider))?
        .query(query);
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(pipeline.build()?)
        .await?;
    Ok((core, release))
}

fn gated() -> drasi_core_types::ComponentName {
    drasi_core_types::ComponentName::try_new("gated").expect("fixture component name")
}

#[tokio::test]
async fn a_pending_bootstrap_delays_running_status() -> Result<()> {
    let (core, release) = core_with_gated_bootstrap_query().await?;
    let handle = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(&gated())?;
    assert!(
        tokio::time::timeout(Duration::from_millis(200), handle.wait_started())
            .await
            .is_err(),
        "the query must not start before its bootstrap completes"
    );
    assert_ne!(
        core.component(gated().as_str()).await?.state,
        LifecycleState::Running
    );
    release.notify_one();
    wait_for_query_status(&core, &gated(), LifecycleState::Running).await?;
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn bootstrap_rows_reach_the_snapshot_but_not_the_outbox() -> Result<()> {
    let (core, release) = core_with_gated_bootstrap_query().await?;
    release.notify_one();
    wait_for_query_status(&core, &gated(), LifecycleState::Running).await?;
    let snapshot = results::snapshot(&core, gated().as_str()).await?;
    assert_eq!(snapshot.as_of_sequence, 0);
    assert_eq!(
        snapshot.to_vec(),
        vec![serde_json::json!({"name": "Alice"})]
    );
    let outbox = core.component_metrics(gated().as_str()).await?;
    assert_eq!((outbox.outbox_size, outbox.outbox_latest_seq), (0, 0));
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_snapshot_is_not_served_before_the_bootstrap_completes() -> Result<()> {
    let (core, release) = core_with_gated_bootstrap_query().await?;
    let early = tokio::time::timeout(
        Duration::from_secs(5),
        results::output(&core, gated().as_str())?.snapshot(),
    )
    .await?;
    assert!(
        early.is_err(),
        "a partial snapshot must not be served during bootstrap: {early:?}"
    );
    release.notify_one();
    wait_for_query_status(&core, &gated(), LifecycleState::Running).await?;
    assert!(results::snapshot(&core, gated().as_str()).await.is_ok());
    core.shutdown().await.result?;
    Ok(())
}
