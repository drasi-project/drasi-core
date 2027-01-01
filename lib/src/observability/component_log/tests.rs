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

use super::*;
use crate::graph::ComponentRole;

async fn drain_ownership(cancel_waiter: bool) {
    use crate::observability::{ComponentLogRuntime, LogPolicy};
    use std::time::Duration;

    let runtime = ComponentLogRuntime::with_capacity(LogPolicy::new("info").unwrap(), 1).unwrap();
    let registry = runtime.registry();
    let held = registry.channels.write().await;
    let _retained_layer = runtime.layer::<tracing_subscriber::Registry>();
    let mut accepted = 0;
    for index in 0..16 {
        accepted += usize::from(runtime.try_log(LogMessage::with_instance(
            LogLevel::Info,
            format!("message {index}"),
            "instance",
            crate::test_fixtures::named_component_id("component"),
            ComponentRole::Source,
        )));
    }
    assert!((1..=2).contains(&accepted));
    assert_eq!(runtime.losses().full, 16 - accepted as u64);
    if cancel_waiter {
        let shutdown = runtime.shutdown(Duration::from_secs(2));
        tokio::pin!(shutdown);
        assert!(futures::poll!(&mut shutdown).is_pending());
    } else {
        assert!(runtime.shutdown(Duration::from_millis(20)).await.is_err());
    }
    drop(held);
    runtime.shutdown(Duration::from_secs(2)).await.unwrap();
    let key = ComponentLogKey::new(
        "instance",
        ComponentRole::Source,
        crate::test_fixtures::named_component_id("component"),
    );
    assert_eq!(registry.log_count_by_key(&key).await, accepted);
    assert!(!runtime.try_log(LogMessage::with_instance(
        LogLevel::Info,
        "late",
        "instance",
        crate::test_fixtures::named_component_id("component"),
        ComponentRole::Source,
    )));
    assert_eq!(runtime.losses().closed, 1);
    runtime.shutdown(Duration::from_secs(2)).await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn timed_out_shutdown_retains_and_drains_capture() {
    drain_ownership(false).await;
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_shutdown_retains_and_drains_capture() {
    drain_ownership(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn capture_drain_is_runtime_flavor_independent() {
    drain_ownership(false).await;
}

#[tokio::test]
async fn removal_is_ordered_after_accepted_log_messages() {
    use crate::observability::{ComponentLogRuntime, LogPolicy};
    let runtime = ComponentLogRuntime::new(LogPolicy::new("info").unwrap()).unwrap();
    let registry = runtime.registry();
    let key = ComponentLogKey::new(
        "instance",
        ComponentRole::Source,
        crate::test_fixtures::named_component_id("component"),
    );
    for _ in 0..32 {
        assert!(runtime.try_log(LogMessage::with_instance(
            LogLevel::Info,
            "stopping",
            "instance",
            crate::test_fixtures::named_component_id("component"),
            ComponentRole::Source,
        )));
    }
    registry.remove_component_by_key(&key).await.unwrap();
    runtime.flush().await.unwrap();
    assert_eq!(registry.log_count_by_key(&key).await, 0);
    runtime
        .shutdown(std::time::Duration::from_secs(2))
        .await
        .unwrap();
    registry.remove_component_by_key(&key).await.unwrap();
}

/// The thread waits for the lock, and the test has nothing to do but to wait for the thread.
#[tokio::test(start_paused = true)]
async fn a_paused_clock_stands_still_during_a_removal() {
    use crate::observability::{ComponentLogRuntime, LogPolicy};
    use std::{sync::mpsc, time::Duration};
    let runtime = ComponentLogRuntime::new(LogPolicy::new("info").unwrap()).unwrap();
    let registry = runtime.registry();
    let component = crate::test_fixtures::named_component_id("component");
    let key = ComponentLogKey::new("instance", ComponentRole::Source, component);
    let (locks, locked) = mpsc::channel();
    let busy = registry.clone();
    let busy = std::thread::spawn(move || {
        let _lock = busy.channels.blocking_write();
        locks.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    });
    locked.recv().unwrap();
    let began = tokio::time::Instant::now();
    let removed = registry.remove_component_by_key(&key);
    let removed = tokio::time::timeout(Duration::from_secs(1), removed).await;
    removed.expect("the clock went on").unwrap();
    assert_eq!(began.elapsed(), Duration::ZERO);
    busy.join().unwrap();
    runtime.shutdown(Duration::from_secs(2)).await.unwrap();
}

use std::sync::Arc;
fn make_key(
    instance: &str,
    role: ComponentRole,
    component: drasi_core_types::ComponentId,
) -> ComponentLogKey {
    ComponentLogKey::new(instance, role, component)
}

#[tokio::test]
async fn test_log_and_get_history() {
    let registry = ComponentLogRegistry::new();

    let msg1 = LogMessage::with_instance(
        LogLevel::Info,
        "First message",
        "instance1",
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentRole::Source,
    );
    let msg2 = LogMessage::with_instance(
        LogLevel::Error,
        "Second message",
        "instance1",
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentRole::Source,
    );

    registry.log(msg1).await;
    registry.log(msg2).await;

    let key = make_key(
        "instance1",
        ComponentRole::Source,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    let history = registry.get_history_by_key(&key).await;
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].message, "First message");
    assert_eq!(history[1].message, "Second message");
    assert_eq!(history[1].level, LogLevel::Error);
}

#[tokio::test]
async fn test_max_history_limit() {
    let registry = ComponentLogRegistry::with_capacity(3, 10);

    for i in 0..5 {
        let msg = LogMessage::with_instance(
            LogLevel::Info,
            format!("Message {i}"),
            "instance1",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
            ComponentRole::Source,
        );
        registry.log(msg).await;
    }

    let key = make_key(
        "instance1",
        ComponentRole::Source,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    let history = registry.get_history_by_key(&key).await;
    assert_eq!(history.len(), 3);
    // Should have messages 2, 3, 4 (oldest removed)
    assert_eq!(history[0].message, "Message 2");
    assert_eq!(history[2].message, "Message 4");
}

#[tokio::test]
async fn test_subscribe_gets_history_and_live() {
    let registry = Arc::new(ComponentLogRegistry::new());

    // Log some history first
    let msg1 = LogMessage::with_instance(
        LogLevel::Info,
        "History 1",
        "instance1",
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentRole::Source,
    );
    registry.log(msg1).await;

    // Subscribe
    let key = make_key(
        "instance1",
        ComponentRole::Source,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    let (history, mut receiver) = registry.subscribe_by_key(&key).await;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].message, "History 1");

    // Log a new message after subscribing
    let registry_clone = registry.clone();
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        let msg2 = LogMessage::with_instance(
            LogLevel::Info,
            "Live message",
            "instance1",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
            ComponentRole::Source,
        );
        registry_clone.log(msg2).await;
    });

    // Should receive the live message
    let live_msg = receiver.recv().await.unwrap();
    assert_eq!(live_msg.message, "Live message");
}

#[tokio::test]
async fn test_remove_component() {
    let registry = ComponentLogRegistry::new();

    let msg = LogMessage::with_instance(
        LogLevel::Info,
        "Test",
        "instance1",
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentRole::Source,
    );
    registry.log(msg).await;

    let key = make_key(
        "instance1",
        ComponentRole::Source,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    assert_eq!(registry.log_count_by_key(&key).await, 1);

    registry.remove_component_by_key(&key).await.unwrap();

    assert_eq!(registry.log_count_by_key(&key).await, 0);
}

#[tokio::test]
async fn test_multiple_components() {
    let registry = ComponentLogRegistry::new();

    let msg1 = LogMessage::with_instance(
        LogLevel::Info,
        "Source log",
        "instance1",
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentRole::Source,
    );
    let msg2 = LogMessage::with_instance(
        LogLevel::Info,
        "Query log",
        "instance1",
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000052")
            .expect("fixture UUID"),
        ComponentRole::ContinuousModel,
    );

    registry.log(msg1).await;
    registry.log(msg2).await;

    let source_key = make_key(
        "instance1",
        ComponentRole::Source,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    let query_key = make_key(
        "instance1",
        ComponentRole::ContinuousModel,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000052")
            .expect("fixture UUID"),
    );

    let source_history = registry.get_history_by_key(&source_key).await;
    let query_history = registry.get_history_by_key(&query_key).await;

    assert_eq!(source_history.len(), 1);
    assert_eq!(query_history.len(), 1);
    assert_eq!(source_history[0].role, ComponentRole::Source);
    assert_eq!(query_history[0].role, ComponentRole::ContinuousModel);
}

#[tokio::test]
async fn test_instance_isolation() {
    // Test that different instances with the same component ID are isolated
    let registry = ComponentLogRegistry::new();

    // Same component ID, different instances
    let msg1 = LogMessage::with_instance(
        LogLevel::Info,
        "Instance 1 log",
        "instance1",
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
            .expect("fixture UUID"),
        ComponentRole::Source,
    );
    let msg2 = LogMessage::with_instance(
        LogLevel::Info,
        "Instance 2 log",
        "instance2",
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
            .expect("fixture UUID"),
        ComponentRole::Source,
    );

    registry.log(msg1).await;
    registry.log(msg2).await;

    let key1 = make_key(
        "instance1",
        ComponentRole::Source,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
            .expect("fixture UUID"),
    );
    let key2 = make_key(
        "instance2",
        ComponentRole::Source,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
            .expect("fixture UUID"),
    );

    let history1 = registry.get_history_by_key(&key1).await;
    let history2 = registry.get_history_by_key(&key2).await;

    // Each instance should only see its own logs
    assert_eq!(history1.len(), 1);
    assert_eq!(history2.len(), 1);
    assert_eq!(history1[0].message, "Instance 1 log");
    assert_eq!(history2[0].message, "Instance 2 log");
}

#[test]
fn test_component_log_key() {
    let key = ComponentLogKey::new(
        "my-instance",
        ComponentRole::Source,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
            .expect("fixture UUID"),
    );
    assert_eq!(
        key.to_string(),
        "my-instance:source:00000000-0000-0000-0000-000000000030"
    );
    assert_eq!(key.instance_id, "my-instance");
    assert_eq!(key.role, ComponentRole::Source);
    assert_eq!(
        key.component_id,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000030")
            .expect("fixture UUID")
    );
}

#[test]
fn all_log_categories_render_through_scoped_keys() {
    for category in ComponentRole::ALL {
        let key = ComponentLogKey::new(
            "instance",
            category,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000033")
                .expect("fixture UUID"),
        );
        assert_eq!(
            key.to_string(),
            format!(
                "instance:{}:00000000-0000-0000-0000-000000000033",
                category.as_str()
            )
        );
        assert_eq!(
            ComponentRole::parse(&category.as_str().to_ascii_uppercase()),
            Some(category)
        );
    }
    // A Continuous Query is not a log category of its own: its logs are kept
    // under its role, `continuousModel`.
    assert_eq!(ComponentRole::parse("continuousQuery"), None);
}

#[tokio::test]
async fn roles_keep_separate_history_live_streams_and_cleanup() {
    let registry = ComponentLogRegistry::new();
    let categories = [
        ComponentRole::Source,
        ComponentRole::ContinuousModel,
        ComponentRole::Reaction,
        ComponentRole::Service,
    ];
    for category in categories {
        let key = ComponentLogKey::new(
            "instance",
            category,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000284")
                .expect("fixture UUID"),
        );
        let (history, mut live) = registry.subscribe_by_key(&key).await;
        assert!(history.is_empty());
        assert!(registry.try_log(LogMessage::with_instance(
            LogLevel::Info,
            key.role.as_str(),
            "instance",
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000284")
                .expect("fixture UUID"),
            category,
        )));
        let message = live.try_recv().unwrap();
        assert_eq!(message.role, category);
        assert_eq!(registry.get_history_by_key(&key).await.len(), 1);
    }
    let model = ComponentLogKey::new(
        "instance",
        ComponentRole::ContinuousModel,
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000284")
            .expect("fixture UUID"),
    );
    registry.remove_component_by_key(&model).await.unwrap();
    assert_eq!(registry.log_count_by_key(&model).await, 0);
    for category in categories
        .into_iter()
        .filter(|category| *category != ComponentRole::ContinuousModel)
    {
        let key = ComponentLogKey::new(
            "instance",
            category,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000284")
                .expect("fixture UUID"),
        );
        assert_eq!(registry.log_count_by_key(&key).await, 1);
    }
}

#[test]
fn test_log_level_ordering() {
    assert!(LogLevel::Trace < LogLevel::Debug);
    assert!(LogLevel::Debug < LogLevel::Info);
    assert!(LogLevel::Info < LogLevel::Warn);
    assert!(LogLevel::Warn < LogLevel::Error);
}

#[test]
fn test_log_level_display() {
    assert_eq!(format!("{}", LogLevel::Trace), "TRACE");
    assert_eq!(format!("{}", LogLevel::Debug), "DEBUG");
    assert_eq!(format!("{}", LogLevel::Info), "INFO");
    assert_eq!(format!("{}", LogLevel::Warn), "WARN");
    assert_eq!(format!("{}", LogLevel::Error), "ERROR");
}
