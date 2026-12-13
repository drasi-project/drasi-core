// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context as _;
use drasi_contracts::sync::MutexExt;
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    result::Result,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex, OnceLock,
    },
};

use async_trait::async_trait;
use bytes::Bytes;
use drasi_core::graph::{IndexBundle, Transaction};
use drasi_core::interface::OutboxPageLimits;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, Notify};

use crate::graph::pipe::journal_budget::{JournalAppend, JournalBudget};
use crate::graph::*;

mod admission;
mod ingress;
mod recovery;
mod replay;
mod retirement;
mod shared;
mod state;
pub use admission::{
    AdmissionOptions, AdmissionReceipt, AdmissionRejection, ProducerSession, ProducerStatus,
};
pub(crate) use ingress::AdmissionActivation;
pub use ingress::{FeedbackAdmission, SourceAdmission};
pub use recovery::QosRecoveryOptions;
pub use replay::{ReplayOptions, ReplayRejection};
pub(crate) use retirement::QosRetirement;
pub(crate) use shared::QosReservation;

mod channel;
mod config;
mod endpoint;
mod open;
mod publish;
mod subscriptions;

use channel::*;
pub use config::{QosChannelDefinition, QosPipeConfig, SubscriptionStart};
use endpoint::Endpoint;
use endpoint::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    position: u64,
    retired: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    version: u32,
    definition: QosChannelDefinition,
    head: u64,
    producer_sequence: Option<u64>,
    cursors: BTreeMap<String, Cursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    admission: Option<admission::AdmissionState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replay: Option<replay::ReplayState>,
    /// The highest incarnation of each producer output whose marker the
    /// channel journaled, on an entry or in its history: kept after the
    /// entries are pruned, it is the floor of that output's next numbering.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    incarnations: BTreeMap<StreamId, u64>,
}

impl Metadata {
    /// Records the incarnation of every marker in `envelope`'s history.
    fn record_incarnations(&mut self, envelope: &ChangeEnvelope) -> Result<(), PipeError> {
        for marker in GraphProducerProgress::history(envelope) {
            let marker = marker.map_err(PipeError::Backend)?;
            let incarnation = self
                .incarnations
                .entry(marker.identity().stream().clone())
                .or_insert(0);
            *incarnation = (*incarnation).max(marker.identity().incarnation());
        }
        Ok(())
    }
}

struct State {
    observations: Arc<crate::observability::QueueObservations>,
    metadata: Metadata,
    entries: BTreeMap<u64, ChangeEnvelope>,
    contexts: BTreeMap<u64, ExecutionContext>,
    timing_floor: Option<u64>,
    oldest: Option<u64>,
    retained: usize,
    source_position: Option<Bytes>,
    page_limits: Option<drasi_core::interface::OutboxPageLimits>,
    budget: Option<JournalBudget>,
    /// The incarnation of the last journaled entry's producer: with
    /// `metadata.producer_sequence`, the last position the channel recorded.
    producer_incarnation: u64,
}

impl State {
    /// The last `(incarnation, sequence)` position the producer appended.
    fn producer_position(&self) -> Option<(u64, u64)> {
        self.metadata
            .producer_sequence
            .map(|sequence| (self.producer_incarnation, sequence))
    }

    fn pending_depth(&self) -> usize {
        let progress = self
            .metadata
            .cursors
            .values()
            .filter(|cursor| !cursor.retired)
            .map(|cursor| cursor.position)
            .min();
        progress.map_or(0, |progress| {
            crate::observability::pending_depth(self.metadata.head, self.oldest, progress)
        })
    }

    /// The metadata with a new read position for `subscriber`, or `None` when
    /// it already has one. A retired subscriber subscribes again as a fresh
    /// start: its old read position is gone, and the new one comes from
    /// `start`, like any new subscriber's.
    fn subscribed(
        &self,
        subscriber: &str,
        start: SubscriptionStart,
    ) -> Result<Option<Metadata>, PipeError> {
        match self.metadata.cursors.get(subscriber) {
            Some(cursor) if !cursor.retired => Ok(None),
            _ => {
                let head = self.metadata.head;
                let floor = self.oldest.map_or(head, |oldest| oldest - 1);
                let position = match start {
                    SubscriptionStart::Earliest => floor,
                    SubscriptionStart::Latest => head,
                    SubscriptionStart::After(position) => position,
                };
                if position > head || position < floor {
                    return Err(backend("new QoS subscriber requested unavailable history"));
                }
                let mut metadata = self.metadata.clone();
                metadata.cursors.insert(
                    subscriber.to_owned(),
                    Cursor {
                        position,
                        retired: false,
                    },
                );
                Ok(Some(metadata))
            }
        }
    }

    fn publish_metadata(&mut self, metadata: Metadata) {
        self.metadata = metadata;
        if let Some(floor) = self.timing_floor {
            let completed = self
                .metadata
                .cursors
                .values()
                .filter(|cursor| !cursor.retired)
                .map(|cursor| cursor.position)
                .min()
                .unwrap_or(self.metadata.head);
            if completed >= floor {
                for (_, context) in self.contexts.range_mut(floor..=completed) {
                    *context = context.clone().without_handled_branch();
                }
                self.timing_floor = self
                    .contexts
                    .range((
                        std::ops::Bound::Excluded(completed),
                        std::ops::Bound::Unbounded,
                    ))
                    .find_map(|(position, context)| context.handled_branch().map(|_| *position));
            }
        }
        self.observations.set_depth(self.pending_depth());
    }
    fn prepare_append(
        &self,
        definition: &QosChannelDefinition,
        envelope: &ChangeEnvelope,
    ) -> Result<(u64, Option<JournalAppend>), PipeError> {
        let remove = self.capacity_removal(definition.capacity);
        let budget = self
            .budget
            .as_ref()
            .map(|budget| budget.prepare(envelope, remove))
            .transpose()?;
        let remove = budget.as_ref().map_or(remove, |append| append.remove);
        Ok((self.retain_from(definition.retention, remove)?, budget))
    }

    /// Plans an append to a shared journal, which has no byte budget.
    fn prepare_shared_append(&self, definition: &QosChannelDefinition) -> Result<u64, PipeError> {
        self.retain_from(
            definition.retention,
            self.capacity_removal(definition.capacity),
        )
    }

    /// The fewest oldest records one append must drop to stay within capacity.
    fn capacity_removal(&self, capacity: NonZeroUsize) -> usize {
        self.retained.saturating_sub(capacity.get() - 1)
    }

    /// The first position retained after dropping the `remove` oldest records
    /// for the next append.
    ///
    /// The window comes from journal metadata (`oldest`, `retained`), never from
    /// `entries`, which is only a page cache when page limits are configured.
    /// Lossless retention reports `CapacityExhausted` instead of dropping a
    /// record that an active subscriber has not completed.
    fn retain_from(&self, retention: RetentionPolicy, remove: usize) -> Result<u64, PipeError> {
        let next = self
            .metadata
            .head
            .checked_add(1)
            .ok_or_else(|| backend("QoS journal sequence exhausted"))?;
        if remove == 0 {
            return Ok(self.oldest.unwrap_or(next));
        }
        let retain_from = self
            .oldest
            .filter(|_| remove <= self.retained)
            .and_then(|oldest| oldest.checked_add(remove as u64))
            .ok_or_else(|| backend("invalid QoS capacity accounting"))?;
        let last_removed = retain_from - 1;
        if retention == RetentionPolicy::Backpressure
            && self
                .metadata
                .cursors
                .values()
                .any(|cursor| !cursor.retired && cursor.position < last_removed)
        {
            return Err(PipeError::CapacityExhausted);
        }
        Ok(retain_from)
    }

    // INVARIANT: configured journal budget
    #[allow(clippy::expect_used)]
    fn append_committed(
        &mut self,
        position: u64,
        message: EnvelopeMessage,
        retain_from: u64,
        budget: Option<JournalAppend>,
        incarnation: u64,
    ) {
        self.producer_incarnation = incarnation;
        if let Some(progress) = self
            .metadata
            .cursors
            .values()
            .filter(|cursor| !cursor.retired)
            .map(|cursor| cursor.position)
            .min()
        {
            self.observations
                .discarded(crate::observability::discarded_pending(
                    self.oldest,
                    retain_from,
                    progress,
                ));
        }
        let EnvelopeMessage {
            envelope,
            execution_context,
        } = message;
        self.contexts.retain(|position, _| *position >= retain_from);
        if !execution_context.is_empty() {
            if execution_context.handled_branch().is_some() {
                self.timing_floor = Some(
                    self.timing_floor
                        .map_or(position, |floor| floor.min(position)),
                );
            }
            self.contexts.insert(position, execution_context);
        }
        self.source_position = envelope.system().source_position().cloned();
        if self.page_limits.is_some() {
            if self
                .entries
                .first_key_value()
                .is_some_and(|(first, _)| *first < retain_from)
            {
                self.entries.clear();
            }
        } else {
            self.entries.retain(|position, _| *position >= retain_from);
            self.entries.insert(position, envelope);
        }
        self.oldest = Some(retain_from);
        self.retained = (position - retain_from + 1) as usize;
        if let Some(append) = budget {
            self.budget
                .as_mut()
                .expect("configured journal budget")
                .apply(append);
        }
    }
}

#[derive(Default)]
struct Bindings {
    generation: u64,
    subscribers: BTreeMap<String, Arc<Binding>>,
    /// Subscribers with a committed, unretired read position: the only ones
    /// that can bind.
    positions: std::collections::BTreeSet<String>,
}

struct Binding {
    generation: u64,
    closed: AtomicBool,
    cancelled: AtomicBool,
    pending: AtomicBool,
}

struct Persistent {
    transaction: Arc<Transaction>,
    key: drasi_core::interface::OutputPartition,
    codec: EnvelopeCodec,
    shared: bool,
}

impl Persistent {
    fn checkpoint_key(&self) -> drasi_core::interface::CheckpointKey {
        drasi_core::interface::CheckpointKey::Journal {
            journal: self.key.clone(),
            key: "qos-state".into(),
        }
    }

    // INVARIANT: the durable pipe checked at open that its transaction has the resources
    // it uses.
    #[allow(clippy::expect_used)]
    async fn read_records(
        &self,
        after: u64,
        limits: Option<drasi_core::interface::OutboxPageLimits>,
    ) -> Result<Vec<(u64, Vec<u8>)>, drasi_core::interface::IndexError> {
        let outbox = self
            .transaction
            .resources()
            .outbox_writer()
            .expect("validated transaction");
        match limits {
            Some(limits) => {
                let records = outbox.read_page(&self.key, after, limits).await?;
                limits.validate_page(&records)?;
                Ok(records)
            }
            None => outbox.read_from(&self.key, after).await,
        }
    }
}

/// A shared bounded journal: one append, independent subscriber completions.
///
/// Volatile and persistent profiles have identical handoff semantics. Persistent
/// appends commit source metadata with the event. Completion is a separate short
/// transaction, never a transaction held open while business code is running.
pub struct QosChannel {
    observations: Arc<crate::observability::QueueObservations>,
    definition: QosChannelDefinition,
    max_bytes: Option<NonZeroUsize>,
    durability: drasi_core::interface::StorageDurability,
    state: Mutex<State>,
    bindings: StdMutex<Bindings>,
    persistent: StdMutex<Option<Arc<Persistent>>>,
    closed: AtomicBool,
    admission_bound: AtomicBool,
    replay_identity: OnceLock<uuid::Uuid>,
    configuring_replay: AtomicBool,
    changed: Notify,
    shared: Option<shared::SharedChannel>,
}

#[derive(Debug, Clone)]
pub struct QosChannelProgress {
    pub accepted: u64,
    pub earliest_available: Option<u64>,
    pub processed: BTreeMap<String, u64>,
    pub retired: Vec<String>,
    pub producer_sequence: Option<u64>,
    pub source_position: Option<Bytes>,
}

/// Resource-level options for a non-shared persistent journal. The budget counts
/// each retained envelope once, independently of its subscriber count.
#[derive(Debug, Clone, Default)]
pub struct QosJournalOptions {
    pub recovery: Option<QosRecoveryOptions>,
    pub max_bytes: Option<NonZeroUsize>,
    pub page_limits: Option<drasi_core::interface::OutboxPageLimits>,
}

/// The incarnation of a journaled entry's immediate producer, from the marker
/// every graph output carries (its producer's or the graph's stamp); 0 only
/// for an envelope published to the channel directly, outside a graph.
fn entry_incarnation(envelope: &ChangeEnvelope) -> Result<u64, PipeError> {
    let progress = GraphProducerProgress::of_output(envelope).map_err(PipeError::Backend)?;
    Ok(progress.map_or(0, |progress| progress.identity().incarnation()))
}

fn backend(message: impl Into<String>) -> PipeError {
    PipeError::Backend(anyhow::anyhow!(message.into()))
}

/// The stored journal format. Version 2 keeps subscribers only as cursors.
const METADATA_VERSION: u32 = 2;

fn initial(definition: &QosChannelDefinition) -> Metadata {
    Metadata {
        version: METADATA_VERSION,
        definition: definition.clone(),
        head: 0,
        producer_sequence: None,
        cursors: BTreeMap::new(),
        admission: None,
        replay: None,
        incarnations: BTreeMap::new(),
    }
}

#[cfg(test)]
mod foundation_tests {
    use super::*;

    fn definition() -> QosChannelDefinition {
        QosChannelDefinition {
            stream: StreamId::try_new("test/out").expect("stream"),
            capacity: const { NonZeroUsize::new(2).expect("capacity") },
            durable: false,
            retention: RetentionPolicy::Backpressure,
        }
    }

    #[test]
    fn invalid_qos_definitions_never_construct_a_channel_or_claim_a_supported_profile() {
        let mut invalid = definition();
        invalid.capacity = NonZeroUsize::new(usize::MAX).expect("capacity");
        assert!(matches!(
            QosChannel::volatile(invalid),
            Err(PipeError::InvalidCapacity)
        ));
        let mut invalid = definition();
        invalid.durable = true;
        assert!(QosChannel::volatile(invalid).is_err());
        for id in ["", "a b", "a\nb"] {
            let config = definition().pipe(
                ResourceId::try_new("queue").expect("id"),
                id,
                SubscriptionStart::Earliest,
            );
            assert!(config.capabilities().is_err());
        }
        let mut config = definition().pipe(
            ResourceId::try_new("queue").expect("id"),
            "subscriber",
            SubscriptionStart::Earliest,
        );
        config.gap_policy = ReplayGapPolicy::SkipWithNotification;
        assert!(config.capabilities().is_err());
        assert_eq!(
            QosChannel::volatile(definition())
                .expect("a channel needs no subscribers")
                .durability(),
            drasi_core::interface::StorageDurability::VOLATILE
        );
    }

    /// A subscriber's position comes from its edge's start the first time it
    /// subscribes, never from the definition, and is kept afterwards.
    #[tokio::test]
    async fn subscribing_creates_one_position_from_the_start_and_keeps_it() {
        let channel = QosChannel::volatile(definition()).expect("channel");
        assert!(
            channel.bind("subscriber", ReplayGapPolicy::Strict).is_err(),
            "binding needs a read position"
        );
        for (subscriber, start) in [
            ("earliest", SubscriptionStart::Earliest),
            ("latest", SubscriptionStart::Latest),
            ("after", SubscriptionStart::After(0)),
        ] {
            channel
                .subscribe(subscriber, start)
                .await
                .expect("subscribed");
        }
        for (start, error) in [
            (SubscriptionStart::After(1), "unavailable history"),
            (SubscriptionStart::Earliest, ""),
        ] {
            let result = channel.subscribe("beyond", start).await;
            if error.is_empty() {
                result.expect("a valid start subscribes");
            } else {
                assert!(result.unwrap_err().to_string().contains(error));
            }
        }
        assert!(channel
            .subscribe("a b", SubscriptionStart::Earliest)
            .await
            .is_err());
        let event = crate::graph::pipe::test_envelope(1);
        channel.publish(&event).await.expect("append");
        channel
            .subscribe("late", SubscriptionStart::Latest)
            .await
            .expect("late subscriber");
        channel
            .subscribe("earliest", SubscriptionStart::Latest)
            .await
            .expect("an existing position is kept");
        let progress = channel.progress().await.expect("progress");
        assert_eq!(progress.processed["earliest"], 0);
        assert_eq!(progress.processed["late"], 1);
        channel.retire("late").await.expect("retired");
        assert!(channel.bind("late", ReplayGapPolicy::Strict).is_err());
        channel.unsubscribe("late").await.expect("already retired");
        // Subscribing a retired subscriber again is a fresh start from its
        // new edge's start, never from the retired position.
        channel
            .publish(&crate::graph::pipe::test_envelope(2))
            .await
            .expect("append");
        channel
            .subscribe("late", SubscriptionStart::Earliest)
            .await
            .expect("a fresh subscription");
        let progress = channel.progress().await.expect("progress");
        assert_eq!(progress.processed["late"], 0);
        assert!(!progress.retired.contains(&"late".to_owned()));
        channel
            .bind("late", ReplayGapPolicy::Strict)
            .expect("bound again");
        channel
            .unsubscribe("never")
            .await
            .expect("nothing to retire");
        channel.shutdown().await.expect("shutdown");
    }

    /// A subscriber rebuilt from its inputs reads the retained history again.
    #[tokio::test]
    async fn a_rewound_subscriber_reads_the_retained_history_again() {
        let channel = QosChannel::volatile(definition()).expect("channel");
        channel
            .subscribe("subscriber", SubscriptionStart::Earliest)
            .await
            .expect("subscribed");
        let pipe = channel
            .bind("subscriber", ReplayGapPolicy::Strict)
            .expect("binding");
        for sequence in 1..=2 {
            channel
                .publish(&crate::graph::pipe::test_envelope(sequence))
                .await
                .expect("append");
        }
        let endpoint = Endpoint {
            channel: channel.clone(),
            subscriber: "subscriber".into(),
            binding: channel.bindings.lock().expect("bindings").subscribers["subscriber"].clone(),
        };
        endpoint.complete(1, false).await.expect("handled");
        endpoint.complete(2, false).await.expect("handled");
        assert_eq!(
            channel.progress().await.expect("progress").processed["subscriber"],
            2
        );
        channel.rewind("subscriber").await.expect("rewound");
        assert_eq!(
            channel.progress().await.expect("progress").processed["subscriber"],
            0
        );
        assert!(channel.rewind("unknown").await.is_err());
        drop(pipe);
        channel.shutdown().await.expect("shutdown");
    }

    #[tokio::test]
    async fn qos_rejects_reused_producer_identity_invalid_progress_and_counter_exhaustion() {
        let channel = QosChannel::volatile(definition()).expect("channel");
        channel
            .subscribe("subscriber", SubscriptionStart::Earliest)
            .await
            .expect("subscribed");
        let mut pipe = channel
            .bind("subscriber", ReplayGapPolicy::Strict)
            .expect("binding");
        assert!(channel.bind("unknown", ReplayGapPolicy::Strict).is_err());
        assert!(channel.bind("subscriber", ReplayGapPolicy::Strict).is_err());
        assert!(channel.retire("subscriber").await.is_err());
        assert!(channel.retire("unknown").await.is_err());
        let event = crate::graph::pipe::test_envelope(1);
        assert_eq!(
            channel.publish(&event).await.expect("append").position(),
            Some(1)
        );
        assert_eq!(
            channel.publish(&event).await.expect("retry").position(),
            Some(1)
        );
        assert!(
            channel
                .publish(&crate::graph::pipe::test_envelope(1))
                .await
                .is_err(),
            "an independently constructed volatile event is not the same immutable retry"
        );
        let wrong_stream = event.derive(
            event.id().clone(),
            event.changes().clone(),
            SystemMetadata::new(StreamId::try_new("another/out").expect("stream"), 2),
        );
        assert!(channel.publish(&wrong_stream).await.is_err());
        let endpoint = Endpoint {
            channel: channel.clone(),
            subscriber: "subscriber".into(),
            binding: channel.bindings.lock().expect("bindings").subscribers["subscriber"].clone(),
        };
        assert!(endpoint.complete(2, false).await.is_err());
        assert!(endpoint.complete(0, false).await.is_err());
        assert_eq!(
            channel.progress().await.expect("progress").processed["subscriber"],
            0
        );
        let mut receiver = pipe.pipe.take_receiver().expect("receiver");
        receiver
            .receive()
            .await
            .expect("receive")
            .expect("event")
            .into_parts()
            .2
            .expect("ack")
            .complete(HandlingOutcome::Handled)
            .await
            .expect("handled");
        assert!(endpoint.complete(0, false).await.is_err());
        pipe.control.cancel();
        channel.retire("subscriber").await.expect("retired");
        assert_eq!(
            channel.progress().await.expect("progress").retired,
            ["subscriber"]
        );
        channel.bindings.lock().expect("bindings").generation = u64::MAX;
        assert!(channel.bind("subscriber", ReplayGapPolicy::Strict).is_err());
        channel.state.lock().await.metadata.head = u64::MAX;
        assert!(channel
            .publish(&crate::graph::pipe::test_envelope(2))
            .await
            .is_err());
        channel.shutdown().await.expect("shutdown");
        assert!(matches!(channel.progress().await, Err(PipeError::Closed)));
    }

    #[tokio::test]
    async fn poisoned_qos_ownership_is_an_error_not_an_empty_journal() {
        for storage in [false, true] {
            let channel = QosChannel::volatile(definition()).expect("channel");
            channel
                .subscribe("subscriber", SubscriptionStart::Earliest)
                .await
                .expect("subscribed");
            let mut pipe = channel
                .bind("subscriber", ReplayGapPolicy::Strict)
                .expect("binding");
            let mut receiver = pipe.pipe.take_receiver().expect("receiver");
            assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if storage {
                    let _guard = channel.persistent.lock().expect("storage");
                    panic!("injected storage ownership failure");
                } else {
                    let _guard = channel.bindings.lock().expect("bindings");
                    panic!("injected binding ownership failure");
                }
            }))
            .is_err());
            assert!(channel.bind("subscriber", ReplayGapPolicy::Strict).is_err());
            assert!(receiver.receive().await.is_err());
            assert!(pipe
                .pipe
                .sender()
                .send(crate::graph::pipe::test_envelope(1))
                .await
                .is_err());
            assert!(pipe.control.is_idle().await.is_err());
            assert!(channel.retire("subscriber").await.is_err());
            if storage {
                assert!(channel.progress().await.is_err());
                assert!(channel.shutdown().await.is_err());
            } else {
                channel
                    .shutdown()
                    .await
                    .expect("storage still has a cleanup owner");
            }
        }
    }
}

/// Whether the journals stored in `indexes` hold admitted writes that their
/// subscriber has not completed: a journal with admission whose head is ahead of
/// a subscriber that still reads, or that no subscriber reads. Erasing such a
/// journal would drop accepted data, so pruning keeps it.
pub(crate) async fn holds_unread_admission(indexes: &IndexBundle) -> anyhow::Result<bool> {
    let Some(checkpoints) = indexes.checkpoint_store() else {
        return Ok(false);
    };
    for (key, checkpoint) in checkpoints.read_all_checkpoints().await? {
        let drasi_core::interface::CheckpointKey::Journal { key, .. } = key else {
            continue;
        };
        if key != "qos-state" {
            continue;
        }
        let bytes = checkpoint
            .source_position
            .context("QoS journal metadata is missing")?;
        let metadata: Metadata =
            serde_json::from_slice(&bytes).context("QoS journal metadata is unreadable")?;
        if metadata.admission.is_none() || metadata.head == 0 {
            continue;
        }
        let mut readers = metadata.cursors.values().filter(|cursor| !cursor.retired);
        let mut any = false;
        if readers.any(|cursor| {
            any = true;
            cursor.position < metadata.head
        }) || !any
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Stores the metadata of an admission journal at `head` whose subscriber, if
/// any, has completed up to `read`, as a journal of a removed source leaves
/// it.
#[cfg(test)]
pub(crate) async fn stage_admission_journal(
    indexes: IndexBundle,
    head: u64,
    read: Option<(u64, bool)>,
) -> anyhow::Result<()> {
    let definition = QosChannelDefinition {
        stream: StreamId::try_new("app/out")?,
        capacity: std::num::NonZeroUsize::new(8).context("capacity")?,
        durable: true,
        retention: RetentionPolicy::Backpressure,
    };
    let one = std::num::NonZeroUsize::MIN;
    let admission = admission::AdmissionState::new(
        AdmissionOptions {
            construction_scope: "scope".into(),
            graph_id: "graph".into(),
            component_id: crate::test_fixtures::component_id(9001),
            max_producers: one,
            receipts_per_producer: one,
        },
        &definition,
    )?;
    let metadata = Metadata {
        version: METADATA_VERSION,
        definition,
        head,
        producer_sequence: None,
        cursors: read
            .map(|(position, retired)| ("reader".to_owned(), Cursor { position, retired }))
            .into_iter()
            .collect(),
        admission: Some(admission),
        replay: None,
        incarnations: BTreeMap::new(),
    };
    let bytes = Bytes::from(serde_json::to_vec(&metadata)?);
    let transaction = Transaction::try_new(indexes)?;
    let checkpoints = transaction
        .resources()
        .checkpoint_store()
        .context("persistent checkpoints")?
        .clone();
    let key = drasi_core::interface::CheckpointKey::Journal {
        journal: drasi_core::interface::OutputPartition::Journal("journal".into()),
        key: "qos-state".into(),
    };
    transaction
        .run(async {
            Ok(checkpoints
                .stage_checkpoint(&key, head, Some(&bytes))
                .await?)
        })
        .await?;
    transaction.shutdown().await?;
    Ok(())
}

#[cfg(test)]
mod storage_tests {
    use drasi_core::graph::IndexProvider;

    #[tokio::test(flavor = "multi_thread")]
    async fn unread_admitted_writes_are_seen_in_storage() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let provider = crate::test_fixtures::rocks_provider(directory.path());
        // (head, reader position and retirement, unread)
        let cases = [
            (0, None, false),
            (3, None, true),
            (3, Some((1, false)), true),
            (3, Some((3, false)), false),
            (3, Some((3, true)), true),
        ];
        for (index, (head, read, unread)) in cases.into_iter().enumerate() {
            let owner = crate::test_fixtures::component_id(9100 + index as u128);
            super::stage_admission_journal(provider.create_indexes("g", &owner).await?, head, read)
                .await?;
            let indexes = provider.create_indexes("g", &owner).await?;
            assert_eq!(
                super::holds_unread_admission(&indexes).await?,
                unread,
                "head {head}, reader {read:?}"
            );
        }
        let empty = provider
            .create_indexes("g", &crate::test_fixtures::component_id(9199))
            .await?;
        assert!(!super::holds_unread_admission(&empty).await?);
        Ok(())
    }
}
