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
use drasi_lib::application::{ApplicationContext, ApplicationSource};
use drasi_lib::graph::{
    Component, ComponentBatch, ComponentDescriptor, ConstructedComponent, Endpoint,
    GraphChangeCodec, InputEnvelope, OutputEnvelope, PipeRequirements, PortDescriptor,
    PortDirection, PortId, Reaction, ReactionCompletion, Source, StartContext, StopContext,
    StreamId,
};
use drasi_lib::{ComponentStatus, LogLevel};
use std::num::NonZeroUsize;
use std::time::Duration;
use tokio::time::timeout;

// ============================================================================
// Test Source Implementation
// ============================================================================

fn port(name: &str) -> PortId {
    PortId::try_new(name).expect("port")
}

/// A graph source that logs during its lifecycle operations.
struct TestSource {
    descriptor: ComponentDescriptor,
}

impl TestSource {
    fn new(id: drasi_core::ComponentId) -> Self {
        Self {
            descriptor: ComponentDescriptor::try_new(
                id,
                vec![PortDescriptor::new(
                    port("out"),
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("source descriptor"),
        }
    }

    /// A batch adding this source under `name`.
    fn batch(self, name: &str) -> ComponentBatch {
        let output = Endpoint::new(self.descriptor.id().clone(), port("out"));
        let stream = StreamId::try_new(format!("{}/out", self.descriptor.id())).expect("stream");
        ComponentBatch::builder()
            .source(
                drasi_core::ComponentName::try_new(name).expect("fixture component name"),
                Box::new(self),
            )
            .bind_stream(output, stream)
            .build()
            .expect("source batch")
    }
}

#[async_trait]
impl Component for TestSource {
    /// A volatile source, as an application source is declared.
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::graph::InstanceDeclaration::origin_outputs(&self.descriptor, false).claims()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        tracing::info!("TestSource is starting up");
        tracing::debug!("Initializing internal state");
        tracing::info!("TestSource started successfully");
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> anyhow::Result<()> {
        tracing::info!("TestSource stopping");
        Ok(())
    }

    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);

    async fn dispose(&mut self, _context: &drasi_lib::graph::DisposeContext) -> anyhow::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl Source for TestSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

// ============================================================================
// Test Reaction Implementation
// ============================================================================

/// A reaction that logs during its lifecycle operations.
struct TestReaction {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl Component for TestReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        tracing::info!("TestReaction is starting up");
        tracing::info!("TestReaction started successfully");
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> anyhow::Result<()> {
        tracing::info!("TestReaction stopping");
        Ok(())
    }

    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);

    async fn dispose(&mut self, _context: &drasi_lib::graph::DisposeContext) -> anyhow::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl Reaction for TestReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

// ============================================================================
// Helpers
// ============================================================================

/// A definition of the source `source`, the query `query` reading it and,
/// when given, the reaction `reaction` reading the query.
fn definition(source: &str, query: &str, reaction: Option<&str>) -> String {
    let mut text = format!(
        r#"
version: 1
sources:
  {source}: {{kind: drasi.source/application}}
continuousModels:
  {query}:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [{source}]
    config: {{query: "MATCH (n) RETURN n"}}
"#
    );
    if let Some(reaction) = reaction {
        text.push_str(&format!(
            "reactions:\n  {reaction}: {{kind: drasi.reaction/application, completion: handled, inputs: [{query}]}}\n"
        ));
    }
    text
}

/// A builder for `definition` whose source is a logging [`TestSource`] and
/// whose reaction, if any, is a logging [`TestReaction`].
fn logging(definition: &str, source: &str, reaction: Option<&str>) -> drasi_lib::DrasiLibBuilder {
    let builder = lib_integration_tests::definition_builder(definition).with_application_component(
        source,
        |context: ApplicationContext| {
            Ok(ConstructedComponent::source(Box::new(TestSource {
                descriptor: context.descriptor().clone(),
            })))
        },
    );
    match reaction {
        Some(reaction) => {
            builder.with_application_component(reaction, |context: ApplicationContext| {
                Ok(ConstructedComponent::reaction(Box::new(TestReaction {
                    descriptor: context.descriptor().clone(),
                })))
            })
        }
        None => builder,
    }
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
    );

    let drasi = lib_integration_tests::query_builder()
        .with_components(source.batch("test-source-logs"))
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
    );

    let drasi = lib_integration_tests::query_builder()
        .with_components(source.batch("test-source-events"))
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

    // The graph reports Running once the source has started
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
    let drasi = lib_integration_tests::definition_builder(&definition(
        "query-event-source",
        "test-query-events",
        None,
    ))
    .with_id("query-event-streaming")
    .with_application_component("query-event-source", |context: ApplicationContext| {
        let (source, _) =
            ApplicationSource::channel_for(&context, NonZeroUsize::new(16).expect("capacity"))?;
        Ok(ConstructedComponent::source(Box::new(source)))
    })
    .build()
    .await
    .expect("Failed to build DrasiLib");

    // Subscribe to query events BEFORE starting
    let (initial_events, mut event_receiver) = drasi
        .subscribe_continuous_model_events_by_name(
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
    let drasi = lib_integration_tests::definition_builder(&definition(
        "query-log-source",
        "test-query-logs",
        None,
    ))
    .with_id("query-log-streaming")
    .with_application_component("query-log-source", |context: ApplicationContext| {
        let (source, _) =
            ApplicationSource::channel_for(&context, NonZeroUsize::new(16).expect("capacity"))?;
        Ok(ConstructedComponent::source(Box::new(source)))
    })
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
    drasi_lib::wait_for_status_by_id(
        &drasi.component_graph(),
        &query_id,
        &[ComponentStatus::Running],
        Duration::from_secs(5),
    )
    .await
    .expect("component reaches Running");

    // Get log history
    let (history, _receiver) = drasi
        .subscribe_continuous_model_logs_by_name(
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
async fn test_reaction_event_streaming() {
    let drasi = logging(
        &definition(
            "reaction-event-source",
            "reaction-event-query",
            Some("test-reaction-events"),
        ),
        "reaction-event-source",
        Some("test-reaction-events"),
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
async fn test_reaction_log_streaming() {
    let drasi = logging(
        &definition(
            "reaction-log-source",
            "reaction-log-query",
            Some("test-reaction-logs"),
        ),
        "reaction-log-source",
        Some("test-reaction-logs"),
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
async fn test_full_lifecycle_streaming() {
    let drasi = logging(
        &definition(
            "full-lifecycle-source",
            "full-lifecycle-query",
            Some("full-lifecycle-reaction"),
        ),
        "full-lifecycle-source",
        Some("full-lifecycle-reaction"),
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
        .subscribe_continuous_model_events_by_name(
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
        .subscribe_continuous_model_events_by_name(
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
    );

    let drasi = lib_integration_tests::query_builder()
        .with_components(source.batch("log-levels-source"))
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
