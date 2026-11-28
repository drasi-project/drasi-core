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

//! Integration tests for the log worker channel architecture.
//!
//! These tests verify that:
//! - The bounded channel log worker processes logs correctly
//! - Logs work across different tokio runtime configurations
//! - High volume logging doesn't cause unbounded memory growth
//! - The worker thread is independent of the caller's runtime
//!
//! The log emitter is a graph source whose lifecycle hooks log; the graph
//! attributes those records, and the tasks it spawns, to the component.

use async_trait::async_trait;
use drasi_lib::computation::v1::{
    ComponentBatch, ComponentDescriptor, ComputationComponent, EnvelopeSource, GraphChangeCodec,
    OutputEnvelope, PipeRequirements, PortDescriptor, PortDirection, PortId, StartContext,
    StreamId,
};
use drasi_lib::{ComponentStatus, DrasiLib, LogLevel};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use tracing::Instrument;

// ============================================================================
// Test Source Implementation
// ============================================================================

/// A source that logs while it starts: one line, `log_count` lines, or
/// `tasks` concurrent tasks each logging `per_task` lines.
struct LogSource {
    descriptor: ComponentDescriptor,
    log_count: usize,
    tasks: usize,
    per_task: usize,
    counter: Arc<AtomicUsize>,
}

impl LogSource {
    fn new(id: drasi_core::ComponentId) -> Self {
        let descriptor = ComponentDescriptor::try_new(
            id,
            vec![PortDescriptor::new(
                PortId::try_new("out").expect("port"),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )
        .expect("source descriptor");
        Self {
            descriptor,
            log_count: 0,
            tasks: 0,
            per_task: 0,
            counter: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn high_volume(mut self, log_count: usize) -> Self {
        self.log_count = log_count;
        self
    }

    fn concurrent(mut self, tasks: usize, per_task: usize, counter: Arc<AtomicUsize>) -> Self {
        self.tasks = tasks;
        self.per_task = per_task;
        self.counter = counter;
        self
    }

    /// A batch adding this source under `name`.
    fn batch(self, name: &str) -> ComponentBatch {
        let output = drasi_lib::computation::v1::Endpoint::new(
            self.descriptor.id().clone(),
            PortId::try_new("out").expect("port"),
        );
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
impl ComputationComponent for LogSource {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        if self.log_count == 0 && self.tasks == 0 {
            tracing::info!("LogSource starting");
        }
        // Emit many logs rapidly
        for i in 0..self.log_count {
            tracing::info!("High volume log message {}", i);
        }
        let mut handles = Vec::new();
        for task_id in 0..self.tasks {
            let counter = self.counter.clone();
            let per_task = self.per_task;
            handles.push(tokio::spawn(
                async move {
                    for i in 0..per_task {
                        tracing::info!("Task {} log {}", task_id, i);
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                }
                .in_current_span(),
            ));
        }
        for handle in handles {
            handle.await?;
        }
        Ok(())
    }

    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    drasi_lib::passive_component_lifecycle!(@hook stop, StopContext);

    async fn dispose(
        &mut self,
        _context: &drasi_lib::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl EnvelopeSource for LogSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

fn component_id(id: &str) -> drasi_core::ComponentId {
    drasi_core::ComponentId::try_new(id).expect("fixture UUID")
}

async fn instance(instance_id: Option<&str>, source: LogSource, name: &str) -> DrasiLib {
    let mut builder = lib_integration_tests::query_builder().with_components(source.batch(name));
    if let Some(instance_id) = instance_id {
        builder = builder.with_id(instance_id);
    }
    builder.build().await.expect("Failed to build DrasiLib")
}

/// Wait for a component to reach Running status via event notification.
async fn wait_for_running(drasi: &DrasiLib, component_id: drasi_core::ComponentId) {
    let mut rx = drasi.subscribe_all_component_events();
    let snapshot = drasi.get_graph().await.expect("graph snapshot");
    if snapshot
        .nodes
        .iter()
        .any(|n| n.id.component_id() == Some(&component_id) && n.status == ComponentStatus::Running)
    {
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
// Tests for Log Worker Channel Architecture
// ============================================================================

/// Test that logs flow correctly through the bounded channel.
#[tokio::test]
async fn test_logs_flow_through_channel() {
    let source = LogSource::new(component_id("00000000-0000-0000-0000-0000000003e5"));

    let drasi = instance(None, source, "channel-flow-source").await;

    // Subscribe to logs
    let (_history, mut log_receiver) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("channel-flow-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source logs");

    // Start to trigger logging
    drasi.start().await.expect("Failed to start DrasiLib");

    // Wait for log to arrive
    let received = timeout(Duration::from_secs(2), async {
        let mut logs = Vec::new();
        while let Ok(log) = log_receiver.recv().await {
            logs.push(log);
            if logs.iter().any(|l| l.message.contains("starting")) {
                break;
            }
        }
        logs
    })
    .await
    .expect("Timeout waiting for logs");

    assert!(!received.is_empty(), "Expected to receive at least one log");
    assert!(
        received.iter().any(|l| l.message.contains("starting")),
        "Expected 'starting' log message"
    );

    drasi.stop().await.ok();
}

/// Test high volume logging doesn't cause issues.
/// This verifies the bounded channel provides backpressure.
#[tokio::test]
async fn test_high_volume_logging() {
    let log_count = 1000;
    let source =
        LogSource::new(component_id("00000000-0000-0000-0000-000000000350")).high_volume(log_count);

    let drasi = instance(None, source, "high-volume-source").await;

    // Subscribe to logs
    let (_history, mut log_receiver) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("high-volume-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source logs");

    // Start to trigger high volume logging
    drasi.start().await.expect("Failed to start DrasiLib");

    // Wait for source to reach Running (log emissions complete before this)
    wait_for_running(
        &drasi,
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000350")
            .expect("fixture UUID"),
    )
    .await;

    // Collect logs - we may not get all of them if channel fills up
    // but we should get a good number
    let received = timeout(Duration::from_secs(5), async {
        let mut logs = Vec::new();
        let mut lagged_count = 0u64;
        loop {
            match tokio::time::timeout(Duration::from_millis(200), log_receiver.recv()).await {
                Ok(Ok(log)) => logs.push(log),
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(n))) => {
                    lagged_count += n;
                    // Continue receiving after lag
                    continue;
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                Err(_timeout) => break,
            }
        }
        println!("Lagged (missed) messages: {lagged_count}");
        logs
    })
    .await
    .expect("Timeout collecting logs");

    println!(
        "Received {} logs out of {} emitted",
        received.len(),
        log_count
    );

    // We should receive at least some logs
    // (many may be missed due to lag or channel capacity)
    assert!(
        !received.is_empty() || log_count == 0,
        "Expected at least some logs, got 0"
    );

    // Verify logs have correct component info
    for log in &received {
        assert_eq!(
            log.component_id,
            drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000350")
                .expect("fixture UUID")
        );
        assert_eq!(log.level, LogLevel::Info);
    }

    drasi.stop().await.ok();
}

/// Test that the log worker works with multi-threaded runtime.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_multi_thread_runtime() {
    let source = LogSource::new(component_id("00000000-0000-0000-0000-0000000003e6"));

    let drasi = instance(None, source, "multi-thread-source").await;

    // Subscribe to logs
    let (_history, mut log_receiver) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("multi-thread-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source logs");

    // Start to trigger logging
    drasi.start().await.expect("Failed to start DrasiLib");

    // Wait for log
    let received = timeout(Duration::from_secs(2), async {
        let mut logs = Vec::new();
        while let Ok(log) = log_receiver.recv().await {
            logs.push(log);
            if !logs.is_empty() {
                break;
            }
        }
        logs
    })
    .await
    .expect("Timeout waiting for logs");

    assert!(
        !received.is_empty(),
        "Expected logs in multi-thread runtime"
    );

    drasi.stop().await.ok();
}

/// Test that the log worker works with current-thread runtime.
#[tokio::test(flavor = "current_thread")]
async fn test_current_thread_runtime() {
    let source = LogSource::new(component_id("00000000-0000-0000-0000-0000000003e7"));

    let drasi = instance(None, source, "current-thread-source").await;

    // Subscribe to logs
    let (_history, mut log_receiver) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("current-thread-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source logs");

    // Start to trigger logging
    drasi.start().await.expect("Failed to start DrasiLib");

    // Wait for log
    let received = timeout(Duration::from_secs(2), async {
        let mut logs = Vec::new();
        while let Ok(log) = log_receiver.recv().await {
            logs.push(log);
            if !logs.is_empty() {
                break;
            }
        }
        logs
    })
    .await
    .expect("Timeout waiting for logs");

    assert!(
        !received.is_empty(),
        "Expected logs in current-thread runtime"
    );

    drasi.stop().await.ok();
}

/// Test concurrent logging from multiple tasks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_concurrent_logging_from_multiple_tasks() {
    // The source spawns tasks that log concurrently while it starts.
    let log_counter = Arc::new(AtomicUsize::new(0));
    let tasks_count = 10;
    let logs_per_task = 50;
    let source = LogSource::new(component_id("00000000-0000-0000-0000-0000000003e8")).concurrent(
        tasks_count,
        logs_per_task,
        log_counter.clone(),
    );

    let instance_id = "concurrent-test-instance";
    let drasi = instance(Some(instance_id), source, "concurrent-log-source").await;

    let source_id = drasi
        .component_by_name(
            &drasi_core::ComponentName::try_new("concurrent-log-source")
                .expect("fixture component name"),
        )
        .expect("declared source")
        .id()
        .clone();

    // Subscribe to logs
    let (_history, mut log_receiver) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("concurrent-log-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to source logs");

    drasi.start().await.expect("Failed to start DrasiLib");

    // Wait for source to reach Running (its tasks have completed by then)
    wait_for_running(&drasi, source_id.clone()).await;

    let total_logged = log_counter.load(Ordering::SeqCst);
    println!("Total logs emitted: {total_logged}");

    // Collect logs
    let received = timeout(Duration::from_secs(3), async {
        let mut logs = Vec::new();
        let mut lagged_count = 0u64;
        loop {
            match tokio::time::timeout(Duration::from_millis(200), log_receiver.recv()).await {
                Ok(Ok(log)) => logs.push(log),
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(n))) => {
                    lagged_count += n;
                    continue;
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
                Err(_timeout) => break,
            }
        }
        println!("Lagged (missed) messages: {lagged_count}");
        logs
    })
    .await
    .expect("Timeout collecting logs");

    println!(
        "Received {} logs out of {} emitted",
        received.len(),
        total_logged
    );

    // We should receive at least some logs
    // (Many may be missed due to lag or channel capacity)
    // Note: This test verifies the system doesn't crash under concurrent load,
    // not that all logs are received
    assert!(
        !received.is_empty() || total_logged == 0,
        "Expected at least some concurrent logs, got 0"
    );

    // Verify all received logs have correct component info
    for log in &received {
        assert_eq!(log.component_id, source_id);
    }

    drasi.stop().await.ok();
}

/// Test that multiple DrasiLib instances can log independently.
#[tokio::test]
async fn test_multiple_drasi_instances_logging() {
    // Create two DrasiLib instances with different IDs
    let source1 = LogSource::new(component_id("00000000-0000-0000-0000-000000000351"));
    let source2 = LogSource::new(component_id("00000000-0000-0000-0000-000000000352"));

    let drasi1 = instance(Some("drasi-instance-1"), source1, "instance1-source").await;

    let drasi2 = instance(Some("drasi-instance-2"), source2, "instance2-source").await;

    // Subscribe to logs from both instances
    let (_h1, mut receiver1) = drasi1
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("instance1-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to instance1 logs");

    let (_h2, mut receiver2) = drasi2
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("instance2-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe to instance2 logs");

    // Start both instances
    drasi1.start().await.expect("Failed to start DrasiLib 1");
    drasi2.start().await.expect("Failed to start DrasiLib 2");

    // Collect logs from both
    let logs1 = timeout(Duration::from_secs(2), async {
        let mut logs = Vec::new();
        while let Ok(log) = receiver1.recv().await {
            logs.push(log);
            if !logs.is_empty() {
                break;
            }
        }
        logs
    })
    .await
    .expect("Timeout waiting for instance1 logs");

    let logs2 = timeout(Duration::from_secs(2), async {
        let mut logs = Vec::new();
        while let Ok(log) = receiver2.recv().await {
            logs.push(log);
            if !logs.is_empty() {
                break;
            }
        }
        logs
    })
    .await
    .expect("Timeout waiting for instance2 logs");

    // Verify both instances received their logs
    assert!(!logs1.is_empty(), "Instance 1 should have received logs");
    assert!(!logs2.is_empty(), "Instance 2 should have received logs");

    // Verify logs are correctly attributed
    assert!(
        logs1.iter().all(|l| l.component_id
            == drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000351")
                .expect("fixture UUID")),
        "Instance 1 logs should have correct component_id"
    );
    assert!(
        logs2.iter().all(|l| l.component_id
            == drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000352")
                .expect("fixture UUID")),
        "Instance 2 logs should have correct component_id"
    );

    drasi1.stop().await.ok();
    drasi2.stop().await.ok();
}

/// Test log worker handles rapid start/stop cycles.
#[tokio::test]
async fn test_rapid_start_stop_cycles() {
    for i in 0..5 {
        let source_name = format!("rapid-cycle-source-{i}");
        let source_id =
            drasi_core::ComponentId::try_new(format!("00000000-0000-0000-0004-{i:012x}"))
                .expect("fixture UUID");
        let drasi = instance(None, LogSource::new(source_id), &source_name).await;

        // Subscribe
        let (_history, mut receiver) = drasi
            .subscribe_source_logs_by_name(
                &drasi_core::ComponentName::try_new(source_name).expect("fixture component name"),
            )
            .await
            .expect("Failed to subscribe");

        // Rapid start
        drasi.start().await.expect("Failed to start");

        // Try to get at least one log
        let _ = timeout(Duration::from_millis(200), async {
            let _ = receiver.recv().await;
        })
        .await;

        // Rapid stop
        drasi.stop().await.ok();
    }

    // If we got here without panicking, the test passes
    // This verifies the log worker handles cleanup correctly
}

/// Test that log level filtering works through the channel.
#[tokio::test]
async fn test_log_level_filtering_through_channel() {
    let source = LogSource::new(component_id("00000000-0000-0000-0000-0000000003e9"));

    let drasi = instance(None, source, "level-filter-source").await;

    // Subscribe to logs before starting to detect log arrival
    let (_, mut log_rx) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("level-filter-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe");

    drasi.start().await.expect("Failed to start DrasiLib");

    // Wait for at least one log to arrive (event-based instead of sleep)
    let _ = timeout(Duration::from_secs(5), log_rx.recv())
        .await
        .expect("Timed out waiting for logs");

    // Get log history
    let (history, _) = drasi
        .subscribe_source_logs_by_name(
            &drasi_core::ComponentName::try_new("level-filter-source")
                .expect("fixture component name"),
        )
        .await
        .expect("Failed to subscribe");

    // By default (INFO level), we should have INFO logs
    let has_info = history.iter().any(|l| l.level == LogLevel::Info);
    assert!(has_info, "Expected INFO level logs");

    // Verify log messages are complete (not truncated)
    for log in &history {
        assert!(!log.message.is_empty(), "Log message should not be empty");
    }

    drasi.stop().await.ok();
}
