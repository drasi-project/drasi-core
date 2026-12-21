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

//! Fixtures shared by DrasiLib's unit tests (the `test-support` feature's
//! [`crate::test_support`] is the public test API): component builders and
//! instances, fixture IDs, a RocksDB provider and event-based waits.
//!
//! The waits replace `sleep()` calls: they use the existing `ComponentEvent` broadcast channel to wait for
//! specific status transitions, avoiding timing-dependent tests.
//!
//! # Usage
//!
//! The sketch is not compiled: these helpers are crate-private test code.
//!
//! ```ignore
//! use crate::{ComponentName, test_fixtures::wait_for_component_status_by_name};
//!
//! // Subscribe BEFORE triggering the action
//! let mut event_rx = graph.subscribe().unwrap();
//!
//! let name = ComponentName::try_new("my-source").unwrap();
//! core.start_component(name.as_str()).await.unwrap();
//!
//! // Wait for the event (no sleep!)
//! wait_for_component_status_by_name(
//!     &mut event_rx,
//!     &graph,
//!     &name,
//!     ComponentStatus::Running,
//!     Duration::from_secs(5),
//! ).await;
//! ```

use std::time::Duration;

use tokio::sync::broadcast;

use crate::component_events::{ComponentEvent, ComponentStatus};
pub(crate) mod creation;
pub(crate) use crate::test_support::lifecycle_contexts;
pub(crate) mod instance;
pub(crate) mod replayable_source;
mod runtime_behavior;

/// The name of the component with this UUID, through DrasiLib's
/// operations: the operations on one component take its name.
pub(crate) async fn name_of(core: &crate::DrasiLib, id: &crate::ComponentId) -> String {
    core.components(crate::status::ComponentFilter::all())
        .await
        .expect("components")
        .into_iter()
        .find(|component| &component.id == id)
        .map(|component| component.name)
        .unwrap_or_else(|| panic!("no component has the UUID {id}"))
}

/// Waits until `condition` holds, polling every 5 ms; panics naming `what`
/// after 10 s.
pub(crate) async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// A RocksDB state store at `path` with a bounded memory budget.
pub(crate) fn rocks_provider(
    path: impl Into<std::path::PathBuf>,
) -> std::sync::Arc<drasi_state_store_rocksdb::provider::RocksDbGraphStateStore> {
    std::sync::Arc::new(drasi_state_store_rocksdb::testing::provider(path))
}

/// Stable fixture UUID selected independently of the component's name.
pub(crate) fn component_id(value: u128) -> crate::config::ComponentId {
    crate::config::ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

/// Stable fixture identity derived from a component name.
pub(crate) fn named_component_id(name: &str) -> crate::graph::ComponentId {
    use crate::graph::ComponentId;
    let namespace = ComponentId::from_uuid(uuid::Uuid::from_u128(
        0x53b06f53_7ab5_4b95_a64d_6deec593e69d,
    ));
    ComponentId::derive_owned(&namespace, name).expect("fixture component identity")
}

pub(crate) fn query_result_value(
    value: &drasi_core::evaluation::variable_value::VariableValue,
) -> serde_json::Value {
    use crate::graph::*;
    use drasi_core::evaluation::context::QueryPartEvaluationContext;
    let query = component_id(765);
    let envelope = QueryChangeCodec::encode_evaluation(
        None,
        &query,
        SystemMetadata::new(StreamId::try_new("codec-parity/out").unwrap(), 1),
        &ResultNodeProjector::try_new("test/codec-parity/out", None).unwrap(),
        &[QueryPartEvaluationContext::Adding {
            after: [("value".into(), value.clone())].into_iter().collect(),
            row_signature: 1,
        }],
        QueryOutputMetadata {
            query_id: query.clone(),
            input_origin: None,
            timestamp: chrono::Utc::now(),
            metadata: Default::default(),
            profiling: None,
        },
    )
    .unwrap()
    .unwrap();
    let result = QueryChangeCodec::to_query_result(&envelope).unwrap();
    let crate::channels::ResultDiff::Add { data, .. } = &result.results[0] else {
        panic!("expected a projected query row");
    };
    data["value"].clone()
}

/// Wait for a specific component to reach a target status via the broadcast channel.
///
/// Consumes events from the receiver until a matching event is found, or the
/// timeout expires. Returns the matching event on success.
///
/// # Panics
///
/// Panics if the timeout expires before a matching event is received (test failure).
pub(crate) async fn wait_for_component_status_by_id(
    event_rx: &mut broadcast::Receiver<ComponentEvent>,
    component_id: &crate::ComponentId,
    expected_status: ComponentStatus,
    timeout: Duration,
) -> ComponentEvent {
    wait_for_event(
        event_rx,
        |e| &e.component_id == component_id && e.status == expected_status,
        timeout,
        &format!("component '{component_id}' to reach {expected_status:?}"),
    )
    .await
}

/// Resolve the declared name once, then wait on that component's actual UUID.
pub(crate) async fn wait_for_component_status_by_name(
    event_rx: &mut broadcast::Receiver<ComponentEvent>,
    graph: &crate::component_graph::ComponentGraphView,
    name: &crate::ComponentName,
    expected_status: ComponentStatus,
    timeout: Duration,
) -> ComponentEvent {
    let snapshot = graph.snapshot().await.expect("fixture graph snapshot");
    let id = snapshot
        .get_component_by_name(name)
        .and_then(|component| component.id.component_id())
        .expect("fixture component must be declared");
    wait_for_component_status_by_id(event_rx, id, expected_status, timeout).await
}

/// Wait for ANY event matching a predicate on the broadcast channel.
///
/// # Panics
///
/// Panics with `description` if the timeout expires.
pub(crate) async fn wait_for_event(
    event_rx: &mut broadcast::Receiver<ComponentEvent>,
    predicate: impl Fn(&ComponentEvent) -> bool,
    timeout: Duration,
    description: &str,
) -> ComponentEvent {
    match tokio::time::timeout(timeout, async {
        loop {
            match event_rx.recv().await {
                Ok(event) if predicate(&event) => return event,
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    eprintln!("Warning: event receiver lagged by {n} events");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => {
                    panic!("Event channel closed while waiting for {description}");
                }
            }
        }
    })
    .await
    {
        Ok(event) => event,
        Err(_) => panic!("Timed out ({timeout:?}) waiting for {description}"),
    }
}

/// Wait for multiple components to each reach a target status.
///
/// All targets must be reached within the timeout. Events for different
/// components can arrive in any order.
///
/// # Panics
///
/// Panics if the timeout expires before all targets are satisfied.
pub(crate) async fn wait_for_all_statuses(
    event_rx: &mut broadcast::Receiver<ComponentEvent>,
    targets: &[(&crate::ComponentId, ComponentStatus)],
    timeout: Duration,
) {
    let mut remaining: Vec<(crate::ComponentId, ComponentStatus)> =
        targets.iter().map(|(id, s)| ((*id).clone(), *s)).collect();

    match tokio::time::timeout(timeout, async {
        while !remaining.is_empty() {
            match event_rx.recv().await {
                Ok(event) => {
                    remaining.retain(|(id, status)| {
                        !(event.component_id == *id && event.status == *status)
                    });
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    eprintln!("Warning: event receiver lagged by {n} events");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => {
                    panic!(
                        "Event channel closed while waiting for statuses. Remaining: {remaining:?}",
                    );
                }
            }
        }
    })
    .await
    {
        Ok(()) => {}
        Err(_) => panic!(
            "Timed out ({timeout:?}) waiting for component statuses. Remaining: {remaining:?}",
        ),
    }
}

/// Applies a whole desired instance through the management layer, as the
/// management tests do when they build the desired state directly.
pub(crate) async fn apply_desired(
    management: &crate::management::Management,
    expected: u64,
    request: String,
    desired: crate::management::DesiredInstance,
) -> anyhow::Result<crate::management::AcceptanceReceipt> {
    management
        .accept(
            expected,
            request,
            crate::management::AuthoringOperation::Definitions(
                crate::management::ConfigurationRequest {
                    desired: Some(desired),
                    additions: Vec::new(),
                },
            ),
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ComponentRole;

    fn make_event(id: crate::ComponentId, status: ComponentStatus) -> ComponentEvent {
        ComponentEvent {
            component_id: id,
            role: ComponentRole::Source,
            kind: None,
            status,
            timestamp: chrono::Utc::now(),
            message: None,
        }
    }

    #[tokio::test]
    async fn test_wait_for_component_status_immediate() {
        let (tx, mut rx) = broadcast::channel(16);
        tx.send(make_event(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                .expect("fixture UUID"),
            ComponentStatus::Running,
        ))
        .unwrap();
        let event = wait_for_component_status_by_id(
            &mut rx,
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                .expect("fixture UUID"),
            ComponentStatus::Running,
            Duration::from_secs(1),
        )
        .await;
        assert_eq!(
            event.component_id,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                .expect("fixture UUID")
        );
    }

    #[tokio::test]
    async fn test_wait_for_component_status_skips_non_matching() {
        let (tx, mut rx) = broadcast::channel(16);
        tx.send(make_event(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                .expect("fixture UUID"),
            ComponentStatus::Starting,
        ))
        .unwrap();
        tx.send(make_event(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000282")
                .expect("fixture UUID"),
            ComponentStatus::Running,
        ))
        .unwrap();
        tx.send(make_event(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                .expect("fixture UUID"),
            ComponentStatus::Running,
        ))
        .unwrap();
        let event = wait_for_component_status_by_id(
            &mut rx,
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                .expect("fixture UUID"),
            ComponentStatus::Running,
            Duration::from_secs(1),
        )
        .await;
        assert_eq!(
            event.component_id,
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                .expect("fixture UUID")
        );
        assert_eq!(event.status, ComponentStatus::Running);
    }

    #[tokio::test]
    async fn test_wait_for_all_statuses() {
        let (tx, mut rx) = broadcast::channel(16);
        tx.send(make_event(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                .expect("fixture UUID"),
            ComponentStatus::Running,
        ))
        .unwrap();
        tx.send(make_event(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000282")
                .expect("fixture UUID"),
            ComponentStatus::Running,
        ))
        .unwrap();
        wait_for_all_statuses(
            &mut rx,
            &[
                (
                    &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                        .expect("fixture UUID"),
                    ComponentStatus::Running,
                ),
                (
                    &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000282")
                        .expect("fixture UUID"),
                    ComponentStatus::Running,
                ),
            ],
            Duration::from_secs(1),
        )
        .await;
    }

    #[tokio::test]
    #[should_panic(expected = "Timed out")]
    async fn test_wait_for_component_status_timeout() {
        let (_tx, mut rx) = broadcast::channel::<ComponentEvent>(16);
        wait_for_component_status_by_id(
            &mut rx,
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004e")
                .expect("fixture UUID"),
            ComponentStatus::Running,
            Duration::from_millis(50),
        )
        .await;
    }
}
