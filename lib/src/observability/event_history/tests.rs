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
use crate::ComponentSemanticKind;
use chrono::Utc;

fn create_test_event(
    component_id: drasi_core_types::ComponentId,
    status: ComponentStatus,
    message: Option<&str>,
) -> ComponentEvent {
    ComponentEvent {
        component_id,
        semantic_kind: ComponentSemanticKind::Source,
        status,
        timestamp: Utc::now(),
        message: message.map(|s| s.to_string()),
    }
}

#[test]
fn test_record_and_get_events() {
    let mut history = ComponentEventHistory::new();

    let event1 = create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    );
    let event2 = create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Running,
        None,
    );

    history.record_event(event1);
    history.record_event(event2);

    let events = history.get_events(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].status, ComponentStatus::Starting);
    assert_eq!(events[1].status, ComponentStatus::Running);
}

#[test]
fn test_max_events_per_component() {
    let mut history = ComponentEventHistory::with_capacity(3, 10);

    for i in 0..5 {
        let event = create_test_event(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID"),
            ComponentStatus::Running,
            Some(&format!("event {i}")),
        );
        history.record_event(event);
    }

    let events = history.get_events(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    assert_eq!(events.len(), 3);
    // Should have events 2, 3, 4 (oldest removed)
    assert_eq!(events[0].message, Some("event 2".to_string()));
    assert_eq!(events[2].message, Some("event 4".to_string()));
}

#[test]
fn test_get_last_error() {
    let mut history = ComponentEventHistory::new();

    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Error,
        Some("First error"),
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Error,
        Some("Second error"),
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Running,
        None,
    ));

    let last_error = history.get_last_error(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    assert_eq!(last_error, Some("Second error".to_string()));
}

#[test]
fn test_get_last_error_none() {
    let mut history = ComponentEventHistory::new();

    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Running,
        None,
    ));

    let last_error = history.get_last_error(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    assert!(last_error.is_none());
}

#[test]
fn test_get_all_events() {
    let mut history = ComponentEventHistory::new();

    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000052")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Running,
        None,
    ));

    let all_events = history.all_events();
    assert_eq!(all_events.len(), 3);
}

#[test]
fn test_remove_component() {
    let mut history = ComponentEventHistory::new();

    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e7")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));

    history.remove_component(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );

    assert_eq!(
        history
            .get_events(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                    .expect("fixture UUID")
            )
            .len(),
        0
    );
    assert_eq!(
        history
            .get_events(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e7")
                    .expect("fixture UUID")
            )
            .len(),
        1
    );
}

#[test]
fn test_event_count() {
    let mut history = ComponentEventHistory::new();

    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Running,
        None,
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e7")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));

    assert_eq!(
        history.event_count(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
                .expect("fixture UUID")
        ),
        2
    );
    assert_eq!(
        history.event_count(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e7")
                .expect("fixture UUID")
        ),
        1
    );
    assert_eq!(
        history.event_count(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000095")
                .expect("fixture UUID")
        ),
        0
    );
    assert_eq!(history.total_event_count(), 3);
}

#[test]
fn test_subscribe_gets_history() {
    let mut history = ComponentEventHistory::new();

    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Starting,
        None,
    ));
    history.record_event(create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Running,
        None,
    ));

    let (events, _receiver) = history.subscribe(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].status, ComponentStatus::Starting);
    assert_eq!(events[1].status, ComponentStatus::Running);
}

#[tokio::test]
async fn test_subscribe_receives_live_events() {
    let mut history = ComponentEventHistory::new();

    // Subscribe before recording
    let (_history, mut receiver) = history.subscribe(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
    );

    // Record a new event
    let event = create_test_event(
        drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e8")
            .expect("fixture UUID"),
        ComponentStatus::Running,
        Some("live event"),
    );
    history.record_event(event);

    // Should receive the live event
    let received = receiver.try_recv().unwrap();
    assert_eq!(received.status, ComponentStatus::Running);
    assert_eq!(received.message, Some("live event".to_string()));
}
