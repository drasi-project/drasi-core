// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::graph::*;
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Default)]
struct Count(AtomicU64);
impl metrics::CounterFn for Count {
    fn increment(&self, value: u64) {
        self.0.fetch_add(value, Ordering::Relaxed);
    }
    fn absolute(&self, value: u64) {
        self.0.fetch_max(value, Ordering::Relaxed);
    }
}

fn recording(owner: &Arc<QueueObservations>) -> (Arc<QueueBinding>, Arc<Count>, Arc<Count>) {
    let blocked = Arc::new(Count::default());
    let drops = Arc::new(Count::default());
    let binding = Arc::new(QueueBinding {
        owner: Arc::downgrade(owner),
        identity: ("test".into(), "graph".into(), "queue".into()),
        depth: Gauge::noop(),
        peak: Gauge::noop(),
        blocked: Counter::from_arc(blocked.clone()),
        drops: Counter::from_arc(drops.clone()),
    });
    owner.state.lock().unwrap().binding = Arc::downgrade(&binding);
    (binding, blocked, drops)
}

fn envelope(sequence: u64) -> ChangeEnvelope {
    use drasi_core::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };
    GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", &sequence.to_string()),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: ElementPropertyMap::new(),
            },
        },
        StreamId::try_new("source/out").unwrap(),
        sequence,
        None,
    )
    .unwrap()
}

fn depth(owner: &QueueObservations) -> usize {
    owner.state.lock().unwrap().depth
}

#[tokio::test]
async fn retained_history_and_pending_eviction_are_distinct() {
    let store =
        MemoryEnvelopeStore::new(NonZeroUsize::new(2).unwrap(), RetentionPolicy::PruneOldest);
    let owner = store.observations().unwrap();
    let (_lease, _, drops) = recording(&owner);
    let generation = store.acquire_generation().unwrap();
    store.append(generation, &envelope(1)).await.unwrap();
    store.append(generation, &envelope(2)).await.unwrap();
    assert_eq!(depth(&owner), 2);
    store.acknowledge(generation, 1).await.unwrap();
    assert_eq!(depth(&owner), 1);
    store.append(generation, &envelope(3)).await.unwrap();
    assert_eq!(
        drops.0.load(Ordering::Relaxed),
        0,
        "completed history is not dropped work"
    );
    store.append(generation, &envelope(4)).await.unwrap();
    assert_eq!(depth(&owner), 2);
    assert_eq!(drops.0.load(Ordering::Relaxed), 1);
    store.acknowledge(generation, 4).await.unwrap();
    assert_eq!(depth(&owner), 0);
    assert!(
        store.next(generation, 2).await.unwrap().is_some(),
        "retained history still exists"
    );
}

#[tokio::test]
async fn retained_capacity_wait_counts_once_even_after_spurious_wakes() {
    let store = Arc::new(MemoryEnvelopeStore::new(
        NonZeroUsize::new(1).unwrap(),
        RetentionPolicy::Backpressure,
    ));
    let owner = store.observations().unwrap();
    let (_lease, blocked, _) = recording(&owner);
    let pipe = RetainedPipe::new(store.clone(), ReplayGapPolicy::Strict).unwrap();
    let sender = pipe.sender();
    sender.send(envelope(1)).await.unwrap();
    let waiting = tokio::task::unconstrained(sender.send(envelope(2)));
    tokio::pin!(waiting);
    assert!(futures::poll!(&mut waiting).is_pending());
    store.notify().notify_waiters();
    assert!(futures::poll!(&mut waiting).is_pending());
    assert_eq!(blocked.0.load(Ordering::Relaxed), 1);
    assert_eq!(depth(&owner), 1);
}

#[tokio::test]
async fn multicast_acknowledgement_disconnect_and_retirement_use_unique_pending_records() {
    let channel = QosChannel::volatile(QosChannelDefinition {
        stream: StreamId::try_new("source/out").unwrap(),
        capacity: NonZeroUsize::new(3).unwrap(),
        durable: false,
        retention: RetentionPolicy::Backpressure,
    })
    .unwrap();
    let resource = ResourceId::try_new("channel").unwrap();
    let resources = BTreeMap::from([(resource.clone(), channel.resource())]);
    let mut pipes = Vec::new();
    for subscriber in ["one", "two", "three"] {
        let config =
            channel
                .definition()
                .pipe(resource.clone(), subscriber, SubscriptionStart::Earliest);
        config.subscribe(&resources).await.unwrap();
        pipes.push(config.create_with_resources(&resources).unwrap());
    }
    let owner = pipes[0].control.observations().unwrap();
    let (_lease, _, drops) = recording(&owner);
    channel.publish(&envelope(1)).await.unwrap();
    channel.publish(&envelope(2)).await.unwrap();
    assert_eq!(depth(&owner), 2);
    let mut receivers: Vec<_> = pipes
        .iter_mut()
        .map(|pipe| pipe.pipe.take_receiver().unwrap())
        .collect();
    for (index, receiver) in receivers.iter_mut().enumerate() {
        receiver
            .receive()
            .await
            .unwrap()
            .unwrap()
            .into_parts()
            .2
            .unwrap()
            .complete(HandlingOutcome::Handled)
            .await
            .unwrap();
        assert_eq!(depth(&owner), if index == 2 { 1 } else { 2 });
    }
    for receiver in receivers.iter_mut().take(2) {
        receiver
            .receive()
            .await
            .unwrap()
            .unwrap()
            .into_parts()
            .2
            .unwrap()
            .complete(HandlingOutcome::Handled)
            .await
            .unwrap();
    }
    pipes[2].control.cancel();
    assert_eq!(
        depth(&owner),
        1,
        "disconnection does not retire an obligation"
    );
    channel.retire("three").await.unwrap();
    assert_eq!(depth(&owner), 0);
    assert_eq!(
        drops.0.load(Ordering::Relaxed),
        0,
        "retirement is not a lossy eviction"
    );
}

#[test]
fn queue_identity_conflicts_are_explicit_and_unbinding_allows_reuse() {
    let telemetry =
        crate::observability::TelemetryOptions::new(crate::observability::TelemetryProfile::Basic)
            .with_instance_id("instance")
            .with_metric_context(
                crate::observability::MetricRegistrationContext::new(
                    Arc::new(metrics::NoopRecorder),
                    Default::default(),
                )
                .unwrap(),
            )
            .resolve("graph", None)
            .unwrap();
    let owner = Arc::new(QueueObservations::default());
    let first = owner.bind(&telemetry, "queue-one").unwrap().unwrap();
    let same = owner.bind(&telemetry, "queue-one").unwrap().unwrap();
    assert!(Arc::ptr_eq(&first, &same));
    assert!(owner.bind(&telemetry, "queue-two").is_err());
    drop(first);
    drop(same);
    let replacement = owner.bind(&telemetry, "queue-two").unwrap().unwrap();
    assert_eq!(replacement.identity.2, "queue-two");
}

#[tokio::test]
async fn paged_retained_reconstruction_restores_current_depth_not_historical_counters() {
    use drasi_core::{graph::IndexProvider, interface::OutboxPageLimits};
    use drasi_index_rocksdb::{
        provider::RocksDbGraphIndexProvider, RocksDbMemoryBudget, RocksIndexOptions,
    };
    let directory = tempfile::TempDir::new().unwrap();
    let open = || async {
        let provider = RocksDbGraphIndexProvider::new(
            directory.path(),
            RocksIndexOptions::new(
                false,
                false,
                RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).unwrap(),
            ),
        );
        let indexes = provider
            .create_indexes(
                "graph",
                &crate::test_helpers::named_component_id("retained"),
            )
            .await
            .unwrap();
        let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1 << 20).unwrap());
        codec.register_schema(GraphChangeCodec::schema()).unwrap();
        IndexedEnvelopeStore::try_new_with_options(
            indexes,
            Arc::new(codec),
            "events",
            NonZeroUsize::new(8).unwrap(),
            RetentionPolicy::Backpressure,
            IndexedJournalOptions {
                max_bytes: None,
                page_limits: Some(OutboxPageLimits {
                    max_records: NonZeroUsize::new(1).unwrap(),
                    max_bytes: NonZeroUsize::new(4096).unwrap(),
                }),
            },
        )
        .unwrap()
    };
    let store = open().await;
    let generation = store.acquire_generation().unwrap();
    let owner = store.observations().unwrap();
    let (lease, _, _) = recording(&owner);
    for sequence in 1..=4 {
        store.append(generation, &envelope(sequence)).await.unwrap();
    }
    store.acknowledge(generation, 1).await.unwrap();
    assert_eq!(depth(&owner), 3);
    store.shutdown().await.unwrap();
    drop(lease);
    drop(store);
    let reopened = open().await;
    let generation = reopened.acquire_generation().unwrap();
    let owner = reopened.observations().unwrap();
    let (_lease, blocked, drops) = recording(&owner);
    assert_eq!(reopened.progress(generation).await.unwrap(), 1);
    assert_eq!(depth(&owner), 3);
    for after in 1..=3 {
        assert!(reopened.next(generation, after).await.unwrap().is_some());
    }
    assert_eq!(
        depth(&owner),
        3,
        "page-cache movement does not change backlog"
    );
    assert_eq!(blocked.0.load(Ordering::Relaxed), 0);
    assert_eq!(drops.0.load(Ordering::Relaxed), 0);
    reopened.shutdown().await.unwrap();
}
