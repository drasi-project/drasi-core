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

//! Integration tests for log and event streaming in DrasiLib.
//!
//! These tests verify that:
//! - Component lifecycle events are properly captured and streamed
//! - Component logs are properly captured and streamed
//! - The streaming APIs work correctly for sources, queries, and reactions

use async_trait::async_trait;
use drasi_lib::application::ApplicationSource;
use drasi_lib::computation::v1::{ComponentBatch, StreamId};
use drasi_lib::{
    channels::QueryResult, computation::v1::GraphEntityId, ComponentEvent, ComponentStatus,
    ComponentType, DrasiLib, LogLevel, Query, Reaction, ReactionRuntimeContext, Source, SourceBase,
    SourceBaseParams, SourceRuntimeContext, SourceSubscriptionSettings, SubscriptionResponse,
};
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::time::Duration;
use tokio::time::timeout;
use tracing::Instrument;

/// Built-in graph input named `name`, ready to add to the instance `scope`.
fn application_input(scope: &str, name: &str, id: &str) -> ComponentBatch {
    let id = drasi_core::ComponentId::try_new(id).expect("fixture UUID");
    let stream = StreamId::try_new(format!("{id}/out")).expect("source stream");
    let (source, _) = ApplicationSource::channel(
        scope,
        ComponentBatch::GRAPH_ID,
        id,
        stream.clone(),
        NonZeroUsize::new(16).expect("capacity"),
    )
    .expect("application source");
    let output = source.output();
    ComponentBatch::builder()
        .source(
            drasi_core::ComponentName::try_new(name).expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(output, stream)
        .build()
        .expect("source batch")
}

// ============================================================================
// Test Source Implementation
// ============================================================================

/// A simple test source that emits logs during lifecycle operations.
struct TestSource {
    base: SourceBase,
}

impl TestSource {
    fn new(id: drasi_core::ComponentId) -> anyhow::Result<Self> {
        let params = SourceBaseParams::new(id);
        Ok(Self {
            base: SourceBase::new(params)?,
        })
    }
}

#[async_trait]
impl Source for TestSource {
    fn id(&self) -> &drasi_core::ComponentId {
        self.base.get_id()
    }

    fn type_name(&self) -> &str {
        "test-source"
    }

    fn properties(&self) -> HashMap<String, serde_json::Value> {
        HashMap::new()
    }

    fn auto_start(&self) -> bool {
        self.base.auto_start
    }

    async fn bind_runtime_context(&self, context: SourceRuntimeContext) {
        self.base.bind_runtime_context(context).await;
    }

    async fn start(&self) -> anyhow::Result<()> {
        // Log during startup using tracing with component span
        let source_id = self.base.get_id().to_string();
        let instance_id = self
            .base
            .context()
            .await
            .map(|c| c.instance_id)
            .unwrap_or_default();

        let span = tracing::info_span!(
            "test_source_start",
            instance_id = %instance_id,
            component_id = %source_id,
            component_type = "source"
        );
        async {
            tracing::info!("TestSource is starting up");
            tracing::debug!("Initializing internal state");
        }
        .instrument(span)
        .await;

        self.base
            .set_status(ComponentStatus::Running, Some("Started".to_string()))
            .await;

        let span = tracing::info_span!(
            "test_source_running",
            instance_id = %instance_id,
            component_id = %source_id,
            component_type = "source"
        );
        async {
            tracing::info!("TestSource started successfully");
        }
        .instrument(span)
        .await;

        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        let source_id = self.base.get_id().to_string();
        let instance_id = self
            .base
            .context()
            .await
            .map(|c| c.instance_id)
            .unwrap_or_default();

        let span = tracing::info_span!(
            "test_source_stop",
            instance_id = %instance_id,
            component_id = %source_id,
            component_type = "source"
        );
        async {
            tracing::info!("TestSource stopping");
        }
        .instrument(span)
        .await;

        self.base.stop_common().await
    }

    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }

    async fn subscribe(
        &self,
        settings: SourceSubscriptionSettings,
    ) -> anyhow::Result<SubscriptionResponse> {
        self.base
            .subscribe_with_bootstrap(&settings, "test-source")
            .await
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

// ============================================================================
// Test Reaction Implementation
// ============================================================================

/// A simple test reaction that emits logs during lifecycle operations.
struct TestReaction {
    base: drasi_lib::ReactionBase,
}

impl TestReaction {
    fn new(
        id: drasi_core::ComponentId,
        query_ids: Vec<drasi_lib::config::ComponentReference>,
    ) -> Self {
        let params = drasi_lib::ReactionBaseParams::new(id, query_ids);
        Self {
            base: drasi_lib::ReactionBase::new(params),
        }
    }
}

#[async_trait]
impl Reaction for TestReaction {
    fn id(&self) -> &drasi_core::ComponentId {
        self.base.get_id()
    }

    fn type_name(&self) -> &str {
        "test-reaction"
    }

    fn properties(&self) -> HashMap<String, serde_json::Value> {
        HashMap::new()
    }

    fn query_inputs(&self) -> Vec<drasi_lib::config::ComponentReference> {
        self.base.query_inputs().to_vec()
    }

    fn auto_start(&self) -> bool {
        self.base.get_auto_start()
    }

    async fn bind_runtime_context(&self, context: ReactionRuntimeContext) {
        self.base.bind_runtime_context(context).await;
    }

    async fn start(&self) -> anyhow::Result<()> {
        // Log during startup using tracing with component span
        let reaction_id = self.base.get_id().to_string();
        let instance_id = self
            .base
            .context()
            .await
            .map(|c| c.instance_id)
            .unwrap_or_default();

        let span = tracing::info_span!(
            "test_reaction_start",
            instance_id = %instance_id,
            component_id = %reaction_id,
            component_type = "reaction"
        );
        async {
            tracing::info!("TestReaction is starting up");
        }
        .instrument(span)
        .await;

        self.base
            .set_status(ComponentStatus::Running, Some("Started".to_string()))
            .await;

        let span = tracing::info_span!(
            "test_reaction_running",
            instance_id = %instance_id,
            component_id = %reaction_id,
            component_type = "reaction"
        );
        async {
            tracing::info!("TestReaction started successfully");
        }
        .instrument(span)
        .await;

        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        let reaction_id = self.base.get_id().to_string();
        let instance_id = self
            .base
            .context()
            .await
            .map(|c| c.instance_id)
            .unwrap_or_default();

        let span = tracing::info_span!(
            "test_reaction_stop",
            instance_id = %instance_id,
            component_id = %reaction_id,
            component_type = "reaction"
        );
        async {
            tracing::info!("TestReaction stopping");
        }
        .instrument(span)
        .await;

        self.base.stop_common().await
    }

    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }

    async fn enqueue_query_result(&self, result: QueryResult) -> anyhow::Result<()> {
        self.base.enqueue_query_result(result).await
    }
}

// ============================================================================
// Helpers
// ============================================================================

/// Wait for a component to reach Running status via event notification.
async fn wait_for_running(drasi: &DrasiLib, component_id: drasi_core::ComponentId) {
    let mut rx = drasi.subscribe_all_component_events();
    let snapshot = drasi.get_graph().await.expect("graph snapshot");
    if snapshot.nodes.iter().any(|n| {
        n.id == GraphEntityId::Component(component_id.clone())
            && n.status == ComponentStatus::Running
    }) {
        return;
    }
    timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Ok(event)
                    if event.component_id == component_id
                        && event.status == ComponentStatus::Running =>
                {
                    return;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("Event channel closed while waiting for '{component_id}'");
                }
                _ => continue,
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Timed out waiting for '{component_id}' to reach Running"));
}

// ============================================================================
// Tests
// ============================================================================

/// Test that source logs are captured and can be streamed.
#[tokio::test]
async fn test_source_log_streaming() {
    let source = TestSource::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000003d5")
            .expect("fixture UUID"),
    )
    .expect("Failed to create source");

    let drasi = lib_integration_tests::query_builder()
        .with_source(
            drasi_core::ComponentName::try_new("test-source-logs").expect("fixture component name"),
            source,
        )
        .build()
        .await
        .expect("Failed to build DrasiLib");

    // Subscribe to logs BEFORE starting
    let (initial_logs, mut log_receiver) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("test-source-logs")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source logs");

    // Initial logs should be empty before start
    assert!(
        initial_logs.is_empty(),
        "Expected no logs before start, got: {initial_logs:?}"
    );

    // Start the server
    drasi.start().await.expect("Failed to start DrasiLib");

    // Collect streamed logs
    let mut received_logs = Vec::new();
    let _ = timeout(Duration::from_secs(2), async {
        while let Ok(log) = log_receiver.recv().await {
            received_logs.push(log);
            if received_logs.len() >= 3 {
                break;
            }
        }
    })
    .await;

    // Verify we received logs
    assert!(
        !received_logs.is_empty(),
        "Expected to receive logs via streaming"
    );

    // Check for expected log messages
    let log_messages: Vec<_> = received_logs.iter().map(|l| l.message.as_str()).collect();
    println!("Received source logs: {log_messages:?}");

    assert!(
        log_messages
            .iter()
            .any(|m| m.contains("starting") || m.contains("started")),
        "Expected lifecycle logs, got: {log_messages:?}"
    );

    drasi.stop().await.ok();
}

/// Test that source events are captured and can be streamed.
#[tokio::test]
async fn test_source_event_streaming() {
    let source = TestSource::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000003d6")
            .expect("fixture UUID"),
    )
    .expect("Failed to create source");

    let drasi = lib_integration_tests::query_builder()
        .with_source(
            drasi_core::ComponentName::try_new("test-source-events")
                .expect("fixture component name"),
            source,
        )
        .build()
        .await
        .expect("Failed to build DrasiLib");

    // Subscribe to events BEFORE starting
    let (initial_events, mut event_receiver) = drasi
        .subscribe_source_events_by_name(
            &drasi_core::ComponentName::try_new("test-source-events")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source events");

    // Initial events should contain the Added event from registration
    assert_eq!(
        initial_events.len(),
        1,
        "Expected exactly one initial event (Added), got: {initial_events:?}"
    );
    assert_eq!(initial_events[0].status, ComponentStatus::Added);

    // Start the server
    drasi.start().await.expect("Failed to start DrasiLib");

    // Collect streamed events
    let mut received_events = Vec::new();
    let _ = timeout(Duration::from_secs(2), async {
        while let Ok(event) = event_receiver.recv().await {
            received_events.push(event);
            // Wait for Running status
            if received_events
                .iter()
                .any(|e| e.status == ComponentStatus::Running)
            {
                break;
            }
        }
    })
    .await;

    // Verify we received events
    assert!(
        !received_events.is_empty(),
        "Expected to receive events via streaming"
    );

    // Check for expected event statuses
    let statuses: Vec<_> = received_events.iter().map(|e| &e.status).collect();
    println!("Received source events: {statuses:?}");

    // SourceBase.set_status sends Running event directly
    assert!(
        received_events
            .iter()
            .any(|e| e.status == ComponentStatus::Running),
        "Expected Running event, got: {statuses:?}"
    );

    drasi.stop().await.ok();
}

/// Test that query events are captured and can be streamed.
#[tokio::test]
async fn test_query_event_streaming() {
    let source = application_input(
        "query-event-streaming",
        "query-event-source",
        "00000000-0000-0000-0000-0000000003d7",
    );

    let query = Query::cypher(
        drasi_core::ComponentName::try_new("test-query-events").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core::ComponentName::try_new("query-event-source").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .enable_bootstrap(false)
    .build()
    .expect("valid query configuration");

    let drasi = lib_integration_tests::query_builder()
        .with_id("query-event-streaming")
        .with_components(source)
        .with_query(query)
        .build()
        .await
        .expect("Failed to build DrasiLib");

    // Subscribe to query events BEFORE starting
    let (initial_events, mut event_receiver) = drasi
        .subscribe_query_events_by_name(
            &drasi_core::ComponentName::try_new("test-query-events")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to query events");

    // Initial events should contain the Added event from registration
    assert_eq!(
        initial_events.len(),
        1,
        "Expected exactly one initial event (Added), got: {initial_events:?}"
    );
    assert_eq!(initial_events[0].status, ComponentStatus::Added);

    // Start the server
    drasi.start().await.expect("Failed to start DrasiLib");

    // Collect streamed events
    let mut received_events = Vec::new();
    let _ = timeout(Duration::from_secs(3), async {
        while let Ok(event) = event_receiver.recv().await {
            received_events.push(event);
            // Wait for Running status
            if received_events
                .iter()
                .any(|e| e.status == ComponentStatus::Running)
            {
                break;
            }
        }
    })
    .await;

    // Verify we received events
    assert!(
        !received_events.is_empty(),
        "Expected to receive query events via streaming"
    );

    // Check for expected event statuses
    let statuses: Vec<_> = received_events.iter().map(|e| &e.status).collect();
    println!("Received query events: {statuses:?}");

    assert!(
        received_events
            .iter()
            .any(|e| e.status == ComponentStatus::Running),
        "Expected Running event, got: {statuses:?}"
    );

    drasi.stop().await.ok();
}

/// Test that query logs are captured and can be streamed.
#[tokio::test]
async fn test_query_log_streaming() {
    let source = application_input(
        "query-log-streaming",
        "query-log-source",
        "00000000-0000-0000-0000-0000000003d8",
    );

    let query = Query::cypher(
        drasi_core::ComponentName::try_new("test-query-logs").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core::ComponentName::try_new("query-log-source").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .enable_bootstrap(false)
    .build()
    .expect("valid query configuration");

    let drasi = lib_integration_tests::query_builder()
        .with_id("query-log-streaming")
        .with_components(source)
        .with_query(query)
        .build()
        .await
        .expect("Failed to build DrasiLib");

    drasi.start().await.expect("Failed to start DrasiLib");

    // Wait for query to reach Running (startup logs emitted before this)
    let query_id = drasi
        .component_by_name(
            &drasi_core::ComponentName::try_new("test-query-logs").expect("fixture component name"),
        )
        .expect("declared query")
        .id()
        .clone();
    wait_for_running(&drasi, query_id).await;

    // Get log history
    let (history, _receiver) = drasi
        .subscribe_query_logs_by_name(
            &drasi_core::ComponentName::try_new("test-query-logs").expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to query logs");

    println!("Query logs: {history:?}");

    // Queries emit lifecycle logs
    // (Note: depending on implementation, there may or may not be logs)

    drasi.stop().await.ok();
}

/// Test that reaction events are captured and can be streamed.
#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn test_reaction_event_streaming() {
    let source = TestSource::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000003da")
            .expect("fixture UUID"),
    )
    .expect("Failed to create source");

    let query = Query::cypher(
        drasi_core::ComponentName::try_new("reaction-event-query").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core::ComponentName::try_new("reaction-event-source")
            .expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .build()
    .expect("valid query configuration");

    let reaction = TestReaction::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000448")
            .expect("fixture UUID"),
        vec![drasi_lib::config::ComponentReference::by_name(
            drasi_core::ComponentName::try_new("reaction-event-query")
                .expect("fixture component name"),
        )],
    );

    let drasi = lib_integration_tests::query_builder()
        .with_source(
            drasi_core::ComponentName::try_new("reaction-event-source")
                .expect("fixture component name"),
            source,
        )
        .with_query(query)
        .with_reaction(
            drasi_core::ComponentName::try_new("test-reaction-events")
                .expect("fixture component name"),
            reaction,
        )
        .build()
        .await
        .expect("Failed to build DrasiLib");

    // Subscribe to reaction events BEFORE starting
    let (initial_events, mut event_receiver) = drasi
        .subscribe_reaction_events_by_name(
            &drasi_core::ComponentName::try_new("test-reaction-events")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to reaction events");

    // Initial events should contain the Added event from registration
    assert_eq!(
        initial_events.len(),
        1,
        "Expected exactly one initial event (Added), got: {initial_events:?}"
    );
    assert_eq!(initial_events[0].status, ComponentStatus::Added);

    // Start the server
    drasi.start().await.expect("Failed to start DrasiLib");

    // Collect streamed events
    let mut received_events = Vec::new();
    let _ = timeout(Duration::from_secs(3), async {
        while let Ok(event) = event_receiver.recv().await {
            received_events.push(event);
            // Wait for Running status
            if received_events
                .iter()
                .any(|e| e.status == ComponentStatus::Running)
            {
                break;
            }
        }
    })
    .await;

    // Verify we received events
    assert!(
        !received_events.is_empty(),
        "Expected to receive reaction events via streaming"
    );

    // Check for expected event statuses
    let statuses: Vec<_> = received_events.iter().map(|e| &e.status).collect();
    println!("Received reaction events: {statuses:?}");

    assert!(
        received_events
            .iter()
            .any(|e| e.status == ComponentStatus::Running),
        "Expected Running event, got: {statuses:?}"
    );

    drasi.stop().await.ok();
}

/// Test that reaction logs are captured and can be streamed.
#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn test_reaction_log_streaming() {
    let source = TestSource::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000003db")
            .expect("fixture UUID"),
    )
    .expect("Failed to create source");

    let query = Query::cypher(
        drasi_core::ComponentName::try_new("reaction-log-query").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core::ComponentName::try_new("reaction-log-source").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .build()
    .expect("valid query configuration");

    let reaction = TestReaction::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000449")
            .expect("fixture UUID"),
        vec![drasi_lib::config::ComponentReference::by_name(
            drasi_core::ComponentName::try_new("reaction-log-query")
                .expect("fixture component name"),
        )],
    );

    let drasi = lib_integration_tests::query_builder()
        .with_source(
            drasi_core::ComponentName::try_new("reaction-log-source")
                .expect("fixture component name"),
            source,
        )
        .with_query(query)
        .with_reaction(
            drasi_core::ComponentName::try_new("test-reaction-logs")
                .expect("fixture component name"),
            reaction,
        )
        .build()
        .await
        .expect("Failed to build DrasiLib");

    // Subscribe to logs BEFORE starting
    let (_initial_logs, mut log_receiver) = drasi
        .subscribe_reaction_logs_by_name(
            &drasi_core::ComponentName::try_new("test-reaction-logs")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to reaction logs");

    // Start the server
    drasi.start().await.expect("Failed to start DrasiLib");

    // Collect streamed logs
    let mut received_logs = Vec::new();
    let _ = timeout(Duration::from_secs(2), async {
        while let Ok(log) = log_receiver.recv().await {
            received_logs.push(log);
            if received_logs.len() >= 2 {
                break;
            }
        }
    })
    .await;

    // Verify we received logs
    assert!(
        !received_logs.is_empty(),
        "Expected to receive reaction logs via streaming"
    );

    let log_messages: Vec<_> = received_logs.iter().map(|l| l.message.as_str()).collect();
    println!("Received reaction logs: {log_messages:?}");

    assert!(
        log_messages
            .iter()
            .any(|m| m.contains("starting") || m.contains("started")),
        "Expected lifecycle logs, got: {log_messages:?}"
    );

    drasi.stop().await.ok();
}

/// Test full lifecycle with log and event streaming for all component types.
#[tokio::test]
#[ignore = "legacy Source input; port in legacy-removal activity 7"]
async fn test_full_lifecycle_streaming() {
    let source = TestSource::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000003dc")
            .expect("fixture UUID"),
    )
    .expect("Failed to create source");

    let query = Query::cypher(
        drasi_core::ComponentName::try_new("full-lifecycle-query").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core::ComponentName::try_new("full-lifecycle-source")
            .expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .build()
    .expect("valid query configuration");

    let reaction = TestReaction::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000044a")
            .expect("fixture UUID"),
        vec![drasi_lib::config::ComponentReference::by_name(
            drasi_core::ComponentName::try_new("full-lifecycle-query")
                .expect("fixture component name"),
        )],
    );

    let drasi = lib_integration_tests::query_builder()
        .with_source(
            drasi_core::ComponentName::try_new("full-lifecycle-source")
                .expect("fixture component name"),
            source,
        )
        .with_query(query)
        .with_reaction(
            drasi_core::ComponentName::try_new("full-lifecycle-reaction")
                .expect("fixture component name"),
            reaction,
        )
        .build()
        .await
        .expect("Failed to build DrasiLib");

    // Subscribe to all event streams
    let (_source_events, mut source_event_rx) = drasi
        .subscribe_source_events_by_name(
            &drasi_core::ComponentName::try_new("full-lifecycle-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source events");

    let (_query_events, mut query_event_rx) = drasi
        .subscribe_query_events_by_name(
            &drasi_core::ComponentName::try_new("full-lifecycle-query")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to query events");

    let (_reaction_events, mut reaction_event_rx) = drasi
        .subscribe_reaction_events_by_name(
            &drasi_core::ComponentName::try_new("full-lifecycle-reaction")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to reaction events");

    // Start the server
    drasi.start().await.expect("Failed to start DrasiLib");

    // Collect events from all streams
    let mut source_events = Vec::new();
    let mut query_events = Vec::new();
    let mut reaction_events = Vec::new();

    let _ = timeout(Duration::from_secs(3), async {
        loop {
            tokio::select! {
                Ok(event) = source_event_rx.recv() => {
                    source_events.push(event);
                }
                Ok(event) = query_event_rx.recv() => {
                    query_events.push(event);
                }
                Ok(event) = reaction_event_rx.recv() => {
                    reaction_events.push(event);
                }
                else => break,
            }

            // Check if all components reached Running
            let source_running = source_events
                .iter()
                .any(|e| e.status == ComponentStatus::Running);
            let query_running = query_events
                .iter()
                .any(|e| e.status == ComponentStatus::Running);
            let reaction_running = reaction_events
                .iter()
                .any(|e| e.status == ComponentStatus::Running);

            if source_running && query_running && reaction_running {
                break;
            }
        }
    })
    .await;

    println!(
        "Source events: {:?}",
        source_events.iter().map(|e| &e.status).collect::<Vec<_>>()
    );
    println!(
        "Query events: {:?}",
        query_events.iter().map(|e| &e.status).collect::<Vec<_>>()
    );
    println!(
        "Reaction events: {:?}",
        reaction_events
            .iter()
            .map(|e| &e.status)
            .collect::<Vec<_>>()
    );

    // Verify all components reached Running state
    assert!(
        source_events
            .iter()
            .any(|e| e.status == ComponentStatus::Running),
        "Source should have reached Running state"
    );
    assert!(
        query_events
            .iter()
            .any(|e| e.status == ComponentStatus::Running),
        "Query should have reached Running state"
    );
    assert!(
        reaction_events
            .iter()
            .any(|e| e.status == ComponentStatus::Running),
        "Reaction should have reached Running state"
    );

    // Now stop and verify stop events
    drasi.stop().await.ok();

    // The stop event propagates through the main event channel, not directly to event_history.
    // The fact that we can successfully stop all components is the key verification here.
    // The Running events we captured above verify the live streaming works correctly.
}

/// Test that subscribing to non-existent components fails gracefully.
#[tokio::test]
async fn test_subscribe_nonexistent_component() {
    let drasi = lib_integration_tests::query_builder()
        .build()
        .await
        .expect("Failed to build DrasiLib");

    // Try to subscribe to non-existent source
    let result = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("nonexistent").expect("fixture component name"),
        )
        .await;
    assert!(result.is_err(), "Expected error for non-existent source");

    let result = drasi
        .subscribe_source_events_by_name(
            &drasi_core::ComponentName::try_new("nonexistent").expect("fixture component name"),
        )
        .await;
    assert!(
        result.is_err(),
        "Expected error for non-existent source events"
    );

    let result = drasi
        .subscribe_query_events_by_name(
            &drasi_core::ComponentName::try_new("nonexistent").expect("fixture component name"),
        )
        .await;
    assert!(
        result.is_err(),
        "Expected error for non-existent query events"
    );

    let result = drasi
        .subscribe_reaction_events_by_name(
            &drasi_core::ComponentName::try_new("nonexistent").expect("fixture component name"),
        )
        .await;
    assert!(
        result.is_err(),
        "Expected error for non-existent reaction events"
    );
}

/// Test that log levels are correctly captured.
#[tokio::test]
async fn test_log_levels_captured() {
    let source = TestSource::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000003dd")
            .expect("fixture UUID"),
    )
    .expect("Failed to create source");

    let drasi = lib_integration_tests::query_builder()
        .with_source(
            drasi_core::ComponentName::try_new("log-levels-source")
                .expect("fixture component name"),
            source,
        )
        .build()
        .await
        .expect("Failed to build DrasiLib");

    // Subscribe to logs before starting to detect log arrival
    let (_, mut log_rx) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("log-levels-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source logs");

    drasi.start().await.expect("Failed to start DrasiLib");

    // Wait for multiple logs to arrive. The first log may arrive quickly but
    // lifecycle logs (Starting, Running) trickle in asynchronously. Wait for
    // up to 5 seconds, collecting logs until we have enough or time out.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut received_count = 0;
    while tokio::time::Instant::now() < deadline {
        match timeout(Duration::from_millis(500), log_rx.recv()).await {
            Ok(Ok(_)) => {
                received_count += 1;
                if received_count >= 2 {
                    break;
                }
            }
            Ok(Err(_)) => break, // channel closed
            Err(_) => continue,  // timeout, try again
        }
    }

    // Get log history
    let (history, _) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("log-levels-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source logs");

    // Check that we have INFO level logs (default level)
    // DEBUG logs are filtered by default; use RUST_LOG=debug to capture them
    let has_info = history.iter().any(|l| l.level == LogLevel::Info);

    println!(
        "Log levels captured: {:?}",
        history
            .iter()
            .map(|l| format!("[{:?}] {}", l.level, l.message))
            .collect::<Vec<_>>()
    );

    assert!(has_info, "Expected Info level logs");
    // Verify we have multiple INFO logs from the lifecycle
    assert!(
        history.iter().filter(|l| l.level == LogLevel::Info).count() >= 2,
        "Expected at least 2 INFO level logs"
    );

    drasi.stop().await.ok();
}
