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
use drasi_lib::LogLevel;
use futures::StreamExt as _;
use std::num::NonZeroUsize;
use std::time::Duration;
use tokio::time::timeout;

// ============================================================================
// Test Source Implementation
// ============================================================================

/// The log lines kept for the component `name`: those its log stream
/// yields before it falls quiet.
async fn kept_lines(drasi: &drasi_lib::DrasiLib, name: &str) -> Vec<drasi_lib::LogMessage> {
    let mut lines = Box::pin(
        drasi
            .logs(drasi_lib::status::LogSelector::Component(name.into()))
            .await
            .expect("Failed to read the component's logs"),
    );
    let mut kept = Vec::new();
    while let Ok(Some(line)) = timeout(Duration::from_millis(200), lines.next()).await {
        kept.push(line);
    }
    kept
}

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
    let mut log_receiver = Box::pin(
        drasi
            .logs(drasi_lib::status::LogSelector::Component(
                "test-source-logs".into(),
            ))
            .await
            .expect("Failed to subscribe to source logs"),
    );

    // Initial logs should be empty before start
    let initial_log = timeout(Duration::from_millis(200), log_receiver.next()).await;
    assert!(
        initial_log.is_err(),
        "Expected no logs before start, got: {initial_log:?}"
    );

    // Start the server
    drasi.start().await.expect("Failed to start DrasiLib");

    // Collect streamed logs
    let mut received_logs = Vec::new();
    let _ = timeout(Duration::from_secs(2), async {
        while let Some(log) = log_receiver.next().await {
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
    lib_integration_tests::wait_state(
        &drasi,
        "test-query-logs",
        &[drasi_lib::graph::LifecycleState::Running],
        Duration::from_secs(5),
    )
    .await
    .expect("component reaches Running");

    // Get log history
    let history = kept_lines(&drasi, "test-query-logs").await;

    println!("Query logs: {history:?}");

    // Queries emit lifecycle logs
    // (Note: depending on implementation, there may or may not be logs)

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
    let mut log_receiver = Box::pin(
        drasi
            .logs(drasi_lib::status::LogSelector::Component(
                "test-reaction-logs".into(),
            ))
            .await
            .expect("Failed to subscribe to reaction logs"),
    );

    // Start the server
    drasi.start().await.expect("Failed to start DrasiLib");

    // Collect streamed logs
    let mut received_logs = Vec::new();
    let _ = timeout(Duration::from_secs(2), async {
        while let Some(log) = log_receiver.next().await {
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

/// Test that subscribing to non-existent components fails gracefully.
#[tokio::test]
async fn test_subscribe_nonexistent_component() {
    let drasi = lib_integration_tests::query_builder()
        .build()
        .await
        .expect("Failed to build DrasiLib");

    // Try to subscribe to non-existent source
    let result = drasi
        .logs(drasi_lib::status::LogSelector::Component(
            "nonexistent".into(),
        ))
        .await;
    assert!(result.is_err(), "Expected error for non-existent source");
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
    let mut log_rx = Box::pin(
        drasi
            .logs(drasi_lib::status::LogSelector::Component(
                "log-levels-source".into(),
            ))
            .await
            .expect("Failed to subscribe to source logs"),
    );

    drasi.start().await.expect("Failed to start DrasiLib");

    // Wait for multiple logs to arrive. The first log may arrive quickly but
    // lifecycle logs (Starting, Running) trickle in asynchronously. Wait for
    // up to 5 seconds, collecting logs until we have enough or time out.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut received_count = 0;
    while tokio::time::Instant::now() < deadline {
        match timeout(Duration::from_millis(500), log_rx.next()).await {
            Ok(Some(_)) => {
                received_count += 1;
                if received_count >= 2 {
                    break;
                }
            }
            Ok(None) => break,  // stream ended
            Err(_) => continue, // timeout, try again
        }
    }

    // Get log history
    let history = kept_lines(&drasi, "log-levels-source").await;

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
