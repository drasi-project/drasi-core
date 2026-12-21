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

use super::*;
use crate::{
    channels::{SourceEvent, SourceEventWrapper},
    profiling::ProfilingMetadata,
};
use drasi_contracts::SourceChangeMetadata;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_query_common::QueryExecutionSettingsExt;
use futures::{stream::FuturesUnordered, StreamExt};
use std::time::Duration;

fn source_id(source: &str) -> ComponentId {
    let value = match source {
        "z-source" => 1,
        "a-source" => 2,
        "earlier" => 3,
        "a" => 4,
        "b" => 5,
        "source" => 6,
        "scheduled" => 7,
        other => panic!("missing explicit fixture component ID for {other}"),
    };
    crate::test_fixtures::component_id(value)
}

fn event(source: &str, sequence: u64, time: i64) -> Arc<SourceEventWrapper> {
    let change = SourceEvent::Change(SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(source, &sequence.to_string()),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: 99_000 - sequence,
            },
            properties: ElementPropertyMap::default(),
        },
    });
    let mut event = SourceEventWrapper::with_sequence(
        source_id(source),
        change,
        chrono::DateTime::from_timestamp_millis(time).unwrap(),
        sequence,
        Some(ProfilingMetadata {
            source_ns: Some(77),
            source_receive_ns: Some(sequence),
            ..Default::default()
        }),
    );
    event.set_source_position(bytes::Bytes::copy_from_slice(&sequence.to_be_bytes()));
    Arc::new(event)
}

/// A source change, or a scheduled futures-due frame with its source metadata.
enum Frame {
    Change(Arc<SourceEventWrapper>),
    Scheduled(SourceChangeMetadata),
}

impl Frame {
    fn metadata(&self) -> (ComponentId, u64, chrono::DateTime<chrono::Utc>) {
        match self {
            Frame::Change(event) => (event.source_id.clone(), event.sequence, event.timestamp),
            Frame::Scheduled(metadata) => (
                metadata.source_id.clone(),
                metadata.sequence.unwrap(),
                metadata.timestamp,
            ),
        }
    }

    fn encode(&self, sequence: u64) -> ChangeEnvelope {
        match self {
            Frame::Change(event) => encode(event.clone(), sequence),
            Frame::Scheduled(metadata) => encode_scheduled(metadata, sequence),
        }
    }
}

fn scheduled_event(source: ComponentId, sequence: u64, time: i64) -> SourceChangeMetadata {
    SourceChangeMetadata {
        version: 1,
        source_id: source,
        sequence: Some(sequence),
        source_position: None,
        timestamp: chrono::DateTime::from_timestamp_millis(time).unwrap(),
        profiling: None,
        schema: None,
    }
}

fn encode_scheduled(metadata: &SourceChangeMetadata, sequence: u64) -> ChangeEnvelope {
    GraphChangeCodec::encode_futures_due_with_metadata(
        metadata,
        &crate::test_fixtures::component_id(721),
        StreamId::try_new(format!("plugin/{}", metadata.source_id)).unwrap(),
        sequence,
    )
    .unwrap()
}

fn config(queue: &ResourceId, rank: usize, source: &str, capacity: usize) -> RankedInputPipeConfig {
    RankedInputPipeConfig {
        queue: queue.clone(),
        capacity,
        source_rank: rank,
        source_id: Some(source_id(source)),
        drop_when_full: false,
    }
}
fn encode(event: Arc<SourceEventWrapper>, sequence: u64) -> ChangeEnvelope {
    GraphChangeCodec::encode_source_event(
        event.clone(),
        &crate::test_fixtures::component_id(721),
        StreamId::try_new(format!("plugin/{}", event.source_id)).unwrap(),
        sequence,
        None,
    )
    .unwrap()
}

#[tokio::test]
async fn ranked_inputs_require_source_metadata_but_allow_untimed_events() {
    let queue = RankedInputQueue::new(1).expect("queue");
    let mut config = config(&ResourceId::try_new("queue").expect("id"), 0, "source", 1);
    // Type validation may defer unresolved resources; creation still rejects them.
    assert!(config.validate_resources(&BTreeMap::new()).is_ok());
    assert!(config.create_with_resources(&BTreeMap::new()).is_err());
    config.capacity = 0;
    assert!(matches!(
        config.capabilities(),
        Err(PipeError::InvalidCapacity)
    ));
    config.capacity = 1;
    let pipe = queue.bind(&config).expect("binding");
    let failure = pipe
        .sender()
        .send(crate::graph::pipe::test_envelope(1))
        .await
        .expect_err("missing source metadata");
    assert!(failure
        .error
        .to_string()
        .contains("omitted source metadata"));
    assert_eq!(failure.acceptance(), AcceptanceState::NotAccepted);
    assert!(pipe.control.is_idle().await.expect("no acceptance"));
    config.source_id = None;
    let mut ranked_queue = RankedInputQueue::new(1)
        .expect("queue")
        .bind(&config)
        .expect("binding");
    let original = crate::graph::pipe::test_envelope(1);
    let untimed = original.derive(
        original.id().clone(),
        original.changes().clone(),
        crate::graph::SystemMetadata::new(original.system().stream().clone(), 1),
    );
    ranked_queue
        .sender()
        .send(untimed)
        .await
        .expect("optional event time");
    let mut receiver = ranked_queue.take_receiver().unwrap();
    let delivery = receiver.receive().await.unwrap().unwrap();
    assert!(delivery.envelope().system().timestamp().is_none());
    assert!(ranked_queue
        .control
        .is_idle()
        .await
        .expect("event was delivered"));
}

#[tokio::test]
async fn draining_a_rank_waits_for_its_accepted_head_behind_another_rank() {
    let queue = RankedInputQueue::new(2).expect("queue");
    let mut config = config(&ResourceId::try_new("queue").expect("id"), 0, "source", 2);
    config.source_id = None;
    let mut first = queue.bind(&config).expect("first rank");
    config.source_rank = 1;
    let mut second = queue.bind(&config).expect("second rank");
    first
        .sender()
        .send(crate::graph::pipe::test_envelope(1))
        .await
        .expect("first");
    second
        .sender()
        .send(crate::graph::pipe::test_envelope(2))
        .await
        .expect("second");
    let mut first_rx = first.take_receiver().expect("first receiver");
    let mut second_rx = second.take_receiver().expect("second receiver");
    second.control.close();
    let mut pending = Box::pin(second_rx.receive());
    assert!(
        futures::poll!(&mut pending).is_pending(),
        "closed does not mean drained"
    );
    assert_eq!(
        first_rx
            .receive()
            .await
            .expect("receive")
            .expect("head")
            .envelope()
            .system()
            .sequence(),
        1
    );
    assert_eq!(
        pending
            .await
            .expect("receive")
            .expect("drained head")
            .envelope()
            .system()
            .sequence(),
        2
    );
    assert!(second_rx.receive().await.expect("end").is_none());
}

#[tokio::test]
async fn exhausted_generations_and_admissions_never_wrap_or_accept_work() {
    let queue = RankedInputQueue::new(1).expect("queue");
    let mut config = config(&ResourceId::try_new("queue").expect("id"), 0, "source", 1);
    config.source_id = None;
    queue.state.lock().expect("state").next_generation = u64::MAX;
    assert!(matches!(queue.bind(&config), Err(PipeError::Backend(_))));
    assert!(queue.state.lock().expect("state").bindings.is_empty());
    queue.state.lock().expect("state").next_generation = 0;
    let pipe = queue.bind(&config).expect("binding");
    queue.state.lock().expect("state").next_admission = u64::MAX;
    let failure = pipe
        .sender()
        .send(crate::graph::pipe::test_envelope(1))
        .await
        .expect_err("admission exhausted");
    assert!(matches!(failure.error, PipeError::Backend(_)));
    assert!(pipe.control.is_idle().await.expect("no acceptance"));
    let control = pipe.control.clone();
    drop(pipe);
    queue.shutdown().await.expect("shutdown");
    assert!(matches!(queue.bind(&config), Err(PipeError::Closed)));
    drop(queue);
    control.close();
    control.cancel();
    assert!(matches!(control.is_idle().await, Err(PipeError::Closed)));
}

#[tokio::test]
async fn poisoned_ranked_owner_fails_closed_and_can_release_a_binding() {
    let queue = RankedInputQueue::new(1).expect("queue");
    let mut config = config(&ResourceId::try_new("queue").expect("id"), 0, "source", 1);
    config.source_id = None;
    let mut pipe = queue.bind(&config).expect("binding");
    let mut receiver = pipe.take_receiver().expect("receiver");
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = queue.state.lock().expect("lock");
        panic!("injected owner failure");
    }))
    .is_err());
    assert!(matches!(
        pipe.sender()
            .send(crate::graph::pipe::test_envelope(1))
            .await
            .expect_err("poisoned")
            .error,
        PipeError::Backend(_)
    ));
    assert!(matches!(
        receiver.receive().await,
        Err(PipeError::Backend(_))
    ));
    assert!(matches!(
        pipe.control.is_idle().await,
        Err(PipeError::Backend(_))
    ));
    assert!(queue.shutdown().await.is_err());
    pipe.control.close();
    pipe.control.cancel();
}

#[tokio::test]
async fn ranked_queues_match_time_declaration_rank_and_raw_sequence_with_all_metadata() {
    let scheduled = "scheduled";
    for sources in [["z-source", "a-source", "earlier"], ["a-source", "z-source", "earlier"]] {
        let order = [
            (source_id("earlier"), 1),
            (source_id(sources[0]), 1),
            (source_id(sources[0]), 2),
            (source_id(sources[1]), 1),
            (source_id(sources[1]), 2),
            (source_id("scheduled"), 1),
        ];
        let queue_id = ResourceId::try_new("inbox").unwrap();
        let queue = RankedInputQueue::new(16).unwrap();
        let bindings = BTreeMap::from([(queue_id.clone(), queue.resource())]);
        let names: Vec<_> = sources.into_iter().chain([scheduled]).collect();
        let mut pipes: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(rank, source)| {
                config(&queue_id, rank, source, 16)
                    .create_with_resources(&bindings)
                    .unwrap()
            })
            .collect();
        let frames = [
            Frame::Change(event("z-source", 2, 2_000)),
            Frame::Change(event("a-source", 2, 2_000)),
            Frame::Change(event("z-source", 1, 2_000)),
            Frame::Change(event("a-source", 1, 2_000)),
            Frame::Change(event("earlier", 1, 1_000)),
            Frame::Scheduled(scheduled_event(source_id("scheduled"), 1, 2_000)),
        ];
        for (ordinal, frame) in frames.iter().enumerate() {
            let rank = names
                .iter()
                .position(|source| source_id(source) == frame.metadata().0)
                .unwrap();
            pipes[rank]
                .pipe
                .sender()
                .send(frame.encode(ordinal as u64 + 100))
                .await
                .unwrap();
        }
        let mut receivers: Vec<_> = pipes
            .iter_mut()
            .map(|pipe| pipe.pipe.take_receiver().unwrap())
            .collect();
        async fn receive(
            receiver: &mut Box<dyn EnvelopeReceiver>,
        ) -> (&mut Box<dyn EnvelopeReceiver>, Delivery) {
            let delivery = receiver.receive().await.unwrap().unwrap();
            (receiver, delivery)
        }
        let mut pending: FuturesUnordered<_> = receivers.iter_mut().map(receive).collect();
        let mut trace = Vec::new();
        for (id, sequence) in &order {
            let expected = frames
                .iter()
                .find(|frame| {
                    let (source, frame_sequence, _) = frame.metadata();
                    &source == id && frame_sequence == *sequence
                })
                .unwrap();
            let (expected_source, expected_sequence, expected_timestamp) = expected.metadata();
            let (receiver, delivered) =
                tokio::time::timeout(Duration::from_secs(2), pending.next())
                    .await
                    .unwrap()
                    .unwrap();
            let metadata = GraphChangeCodec::source_metadata(delivered.envelope())
                .unwrap()
                .unwrap();
            assert_eq!(metadata.source_id, expected_source);
            assert_eq!(metadata.sequence, Some(expected_sequence));
            assert_eq!(metadata.timestamp, expected_timestamp);
            assert_ne!(
                delivered.envelope().system().sequence(),
                metadata.sequence.unwrap()
            );
            match expected {
                Frame::Change(event) => {
                    assert_eq!(metadata.profiling, event.profiling);
                    assert_eq!(
                        metadata.source_position.as_deref(),
                        event.source_position.as_deref()
                    );
                    let SourceEvent::Change(change) = &event.event else {
                        unreachable!("fixture frames are changes")
                    };
                    assert_eq!(
                        GraphChangeCodec::decode_changes(delivered.envelope()).unwrap(),
                        vec![change.clone()]
                    );
                }
                Frame::Scheduled(_) => {
                    assert!(GraphChangeCodec::is_futures_due(delivered.envelope()))
                }
            }
            trace.push((metadata.source_id, metadata.sequence.unwrap()));
            pending.push(receive(receiver));
        }
        assert_eq!(trace, order);
    }
}

#[tokio::test]
async fn shared_capacity_closure_and_generation_fences_do_not_wait_for_quiet_sources() {
    let id = ResourceId::try_new("inbox").unwrap();
    let queue = RankedInputQueue::new(1).unwrap();
    let resources = BTreeMap::from([(id.clone(), queue.resource())]);
    let mut first = config(&id, 0, "a", 1)
        .create_with_resources(&resources)
        .unwrap();
    let mut second = config(&id, 1, "b", 1)
        .create_with_resources(&resources)
        .unwrap();
    let first_receiver = first.pipe.take_receiver().unwrap();
    let mut second_receiver = second.pipe.take_receiver().unwrap();
    let old_sender = first.pipe.sender();
    old_sender
        .send(encode(event("a", 1, 1000), 10))
        .await
        .unwrap();
    let second_sender = second.pipe.sender();
    let mut blocked = Box::pin(second_sender.send(encode(event("b", 1, 1000), 11)));
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut blocked)
            .await
            .is_err()
    );
    drop(first_receiver);
    tokio::time::timeout(Duration::from_secs(2), blocked)
        .await
        .unwrap()
        .unwrap();
    let mut replacement = config(&id, 0, "a", 1)
        .create_with_resources(&resources)
        .unwrap();
    let _quiet = replacement.pipe.take_receiver().unwrap();
    first.control.cancel();
    assert!(old_sender
        .send(encode(event("a", 2, 1000), 12))
        .await
        .is_err());
    let delivered = tokio::time::timeout(Duration::from_secs(2), second_receiver.receive())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        GraphChangeCodec::source_metadata(delivered.envelope())
            .unwrap()
            .unwrap()
            .source_id,
        source_id("b")
    );
    assert_eq!(queue.state.lock().unwrap().heap.len(), 0);
}

#[tokio::test]
async fn lossy_admission_and_missing_source_sequence_are_explicit() {
    use crate::graph::{ChangeEnvelope, ContextEntry, ContextValue};

    let id = ResourceId::try_new("inbox").unwrap();
    let queue = RankedInputQueue::new(1).unwrap();
    let resources = BTreeMap::from([(id.clone(), queue.resource())]);
    let mut config = config(&id, 0, "source", 1);
    config.drop_when_full = true;
    let pipe = config.create_with_resources(&resources).unwrap();
    let sender = pipe.pipe.sender();
    sender
        .send(encode(event("source", 1, 1000), 10))
        .await
        .unwrap();
    sender
        .send(encode(event("source", 2, 1000), 11))
        .await
        .unwrap();
    assert_eq!(queue.state.lock().unwrap().heap.len(), 1);
    assert_eq!(pipe.control.metrics().unwrap().discarded, 1);
    let original = encode(event("source", 3, 1000), 12);
    let mut metadata = GraphChangeCodec::source_metadata(&original)
        .unwrap()
        .unwrap();
    metadata.sequence = None;
    let mut missing = ChangeEnvelope::new(
        original.id().clone(),
        original.changes().clone(),
        original.system().as_ref().clone(),
    );
    missing
        .append_annotation(
            ContextEntry::try_new(
                crate::test_fixtures::component_id(77),
                "drasi.source-change.v1",
                ContextValue::Bytes(serde_json::to_vec(&metadata).unwrap().into()),
            )
            .unwrap(),
        )
        .unwrap();
    let error = sender.send(missing).await.unwrap_err();
    assert!(format!("{error:#}").contains("authoritative event sequence"));
}

#[tokio::test]
async fn ranked_queues_distinguish_colliding_source_from_scheduled_work() {
    let colliding_name = drasi_core_types::ComponentName::try_new("__future_queue__").unwrap();
    let data_source_id = crate::test_fixtures::component_id(8);
    let scheduled_source_id = source_id("scheduled");
    let config = crate::builder::QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_input_by_id(data_source_id.clone())
    .build()
    .with_assigned_id(ComponentId::generate());
    let settings = QueryExecutionSettings::from_configuration(&config).expect("fixture settings");
    settings.validate(None).unwrap();

    let timestamp = chrono::DateTime::from_timestamp_millis(2000).unwrap();
    let data = Arc::new(SourceEventWrapper::with_sequence(
        data_source_id.clone(),
        SourceEvent::Change(SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new(colliding_name.as_str(), "data"),
                    labels: vec!["Item".into()].into(),
                    effective_from: 1,
                },
                properties: ElementPropertyMap::default(),
            },
        }),
        timestamp,
        129,
        None,
    ));
    let scheduled = SourceChangeMetadata {
        version: 1,
        source_id: scheduled_source_id,
        sequence: Some(1),
        source_position: None,
        timestamp,
        profiling: None,
        schema: None,
    };
    let queue_id = ResourceId::try_new("colliding-inputs").unwrap();
    let queue = RankedInputQueue::new(2).unwrap();
    let bindings = BTreeMap::from([(queue_id.clone(), queue.resource())]);
    let mut data_pipe = RankedInputPipeConfig {
        queue: queue_id.clone(),
        capacity: 2,
        source_rank: 0,
        source_id: Some(data_source_id),
        drop_when_full: false,
    }
    .create_with_resources(&bindings)
    .unwrap();
    let mut scheduled_pipe = RankedInputPipeConfig {
        queue: queue_id,
        capacity: 2,
        source_rank: 1,
        source_id: None,
        drop_when_full: false,
    }
    .create_with_resources(&bindings)
    .unwrap();
    scheduled_pipe
        .pipe
        .sender()
        .send(encode_scheduled(&scheduled, 1))
        .await
        .unwrap();
    data_pipe
        .pipe
        .sender()
        .send(encode(data, 130))
        .await
        .unwrap();
    let data = data_pipe
        .pipe
        .take_receiver()
        .unwrap()
        .receive()
        .await
        .unwrap()
        .unwrap();
    let scheduled = scheduled_pipe
        .pipe
        .take_receiver()
        .unwrap()
        .receive()
        .await
        .unwrap()
        .unwrap();
    assert!(!GraphChangeCodec::is_futures_due(data.envelope()));
    assert!(GraphChangeCodec::is_futures_due(scheduled.envelope()));
    assert_eq!(
        GraphChangeCodec::source_metadata(data.envelope())
            .unwrap()
            .unwrap()
            .sequence,
        Some(129)
    );
}
