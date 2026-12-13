// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Publishing envelopes to a QoS channel.

use super::*;

impl QosChannel {
    /// Commit one immutable event to every required subscriber's journal.
    /// The producer must serialize its stream and retain an event while retrying.
    pub async fn publish(&self, envelope: &ChangeEnvelope) -> Result<EnqueueReceipt, PipeError> {
        self.publish_message(&envelope.clone().into()).await
    }

    pub async fn publish_message(
        &self,
        message: &EnvelopeMessage,
    ) -> Result<EnqueueReceipt, PipeError> {
        self.publish_bound(message, None).await
    }

    pub(super) async fn publish_bound(
        &self,
        message: &EnvelopeMessage,
        endpoint: Option<&Endpoint>,
    ) -> Result<EnqueueReceipt, PipeError> {
        if self.shared.is_some() {
            return self.publish_shared(message, endpoint).await;
        }
        let envelope = &message.envelope;
        if envelope.system().stream() != &self.definition.stream {
            return Err(backend("QoS channel received an event from another stream"));
        }
        let incarnation = entry_incarnation(envelope)?;
        let mut replay_candidate = None;
        let mut blocked = false;
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let mut state = self.state.lock().await;
            self.check()?;
            if let Some(endpoint) = endpoint {
                endpoint.check()?;
                if endpoint.binding.closed.load(Ordering::Acquire) {
                    return Err(PipeError::Closed);
                }
            }
            let sequence = envelope.system().sequence();
            if let Some(replay) = &state.metadata.replay {
                let candidate = match &replay_candidate {
                    Some(candidate) => candidate,
                    None => replay_candidate.insert(replay::Candidate::new(
                        envelope,
                        &self.storage()?.ok_or(PipeError::Closed)?.codec,
                    )?),
                };
                if let Some(position) = replay.check(candidate)? {
                    return Ok(EnqueueReceipt::new(envelope.id().clone()).with_position(position));
                }
                if let Some(previous) = state.metadata.producer_sequence {
                    if sequence <= previous {
                        return Err(ReplayRejection::TransportSequence {
                            previous,
                            received: sequence,
                        }
                        .into());
                    }
                }
            } else if !drasi_contracts::live_position_is_new(
                state.producer_position(),
                (incarnation, sequence),
            )
            .map_err(|error| PipeError::Backend(error.into()))?
            {
                // At or below the last position in the same numbering: only
                // the retained entry itself, sent again, is accepted.
                if let Some(position) = self
                    .retained_sequence(&mut state, incarnation, sequence)
                    .await?
                {
                    if let Some(endpoint) = endpoint {
                        endpoint.check()?;
                    }
                    let saved = &state.entries[&position];
                    // Full comparison includes source position and branch context.
                    let same = if let Some(store) = self.storage()? {
                        store
                            .codec
                            .encode(saved)
                            .map_err(|error| backend(error.to_string()))?
                            == store
                                .codec
                                .encode(envelope)
                                .map_err(|error| backend(error.to_string()))?
                    } else {
                        Arc::ptr_eq(saved.event(), envelope.event())
                            && saved.context_identity() == envelope.context_identity()
                            && saved
                                .annotations()
                                .entries()
                                .eq(envelope.annotations().entries())
                    };
                    if same {
                        return Ok(
                            EnqueueReceipt::new(envelope.id().clone()).with_position(position)
                        );
                    }
                }
                return Err(backend("QoS producer sequence regressed, changed, or is outside retained retry history"));
            }
            if state.metadata.admission.is_some() {
                return Err(backend(
                    "this channel requires a registered producer session for new admission",
                ));
            }
            let (retain_from, budget) = match state.prepare_append(&self.definition, envelope) {
                Ok(prepared) => prepared,
                Err(PipeError::CapacityExhausted) => {
                    if !blocked {
                        self.observations.blocked();
                        blocked = true;
                    }
                    drop(state);
                    notified.await;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let position = state
                .metadata
                .head
                .checked_add(1)
                .ok_or_else(|| backend("QoS journal sequence exhausted"))?;
            let mut metadata = state.metadata.clone();
            metadata.head = position;
            metadata.producer_sequence = Some(sequence);
            metadata.record_incarnations(envelope)?;
            if let (Some(replay), Some(candidate)) = (&mut metadata.replay, &replay_candidate) {
                replay.record(candidate, position);
            }
            let _wake = WakeOnDrop(&self.changed);
            self.persist(&metadata, Some((position, envelope, retain_from)))
                .await?;
            state.append_committed(position, message.clone(), retain_from, budget, incarnation);
            state.publish_metadata(metadata);
            if endpoint.is_some_and(|endpoint| endpoint.check().is_err()) {
                return Err(PipeError::AcceptanceUnknown {
                    source: anyhow::anyhow!("QoS endpoint revoked during acceptance"),
                });
            }
            return Ok(EnqueueReceipt::new(envelope.id().clone()).with_position(position));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_core::graph::IndexProvider as _;
    use std::{path::Path, time::Duration};

    const STREAM: &str = "producer/out";

    async fn open(path: &Path) -> Arc<QosChannel> {
        let indexes = crate::test_fixtures::rocks_provider(path)
            .create_indexes("numbering", &crate::test_fixtures::component_id(612))
            .await
            .unwrap();
        let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1 << 20).unwrap());
        codec.register_schema(GraphChangeCodec::schema()).unwrap();
        let channel = QosChannel::persistent(
            QosChannelDefinition {
                stream: StreamId::try_new(STREAM).unwrap(),
                capacity: NonZeroUsize::new(16).unwrap(),
                durable: true,
                retention: RetentionPolicy::Backpressure,
            },
            indexes,
            codec,
            "journal",
        )
        .await
        .unwrap();
        channel
            .subscribe("reader", SubscriptionStart::Earliest)
            .await
            .unwrap();
        channel
    }

    fn stream() -> StreamId {
        StreamId::try_new(STREAM).unwrap()
    }

    /// A channel keeps the highest incarnation of every output whose marker
    /// it journaled, on an entry or beneath it (a relay's origin), after the
    /// entries are read and across a reopen: the floor of those outputs'
    /// next numbering.
    #[tokio::test]
    async fn recorded_incarnations_outlive_the_entries_that_carried_them() {
        let directory = tempfile::tempdir().unwrap();
        let relay_incarnation = 1_765_000_000_000_000;
        let origin_stream = StreamId::try_new("origin/out").unwrap();
        let origin = GraphProducerIdentity::volatile(
            "scope".into(),
            "graph".into(),
            crate::test_fixtures::component_id(614),
            origin_stream.clone(),
            1_765_000_200_000_000,
        )
        .unwrap();
        let mut origin_output =
            GraphChangeCodec::encode_changes(&[], origin_stream.clone(), 5, None).unwrap();
        GraphProducerProgress::stamp(&mut origin_output, &origin, 5).unwrap();
        let mut relayed =
            GraphChangeCodec::derive_changes(&origin_output, &[], stream(), 1).unwrap();
        let relay = GraphProducerIdentity::volatile(
            "scope".into(),
            "graph".into(),
            crate::test_fixtures::component_id(613),
            stream(),
            relay_incarnation,
        )
        .unwrap();
        GraphProducerProgress::stamp(&mut relayed, &relay, 1).unwrap();
        let channel = open(directory.path()).await;
        assert_eq!(position(&channel, &relayed).await.unwrap(), 1);
        assert_eq!(read(&channel, 1).await, [(relay_incarnation, 1)]);
        channel.shutdown().await.unwrap();
        drop(channel);
        let channel = open(directory.path()).await;
        assert_eq!(
            channel.recorded_incarnation(&stream()).await.unwrap(),
            relay_incarnation
        );
        assert_eq!(
            channel.recorded_incarnation(&origin_stream).await.unwrap(),
            origin.incarnation()
        );
        assert_eq!(
            channel
                .recorded_incarnation(&StreamId::try_new("other/out").unwrap())
                .await
                .unwrap(),
            0
        );
    }

    /// The output `sequence` of the numbering `incarnation` (unmarked for 0),
    /// carrying `value`.
    fn output(incarnation: u64, sequence: u64, value: &str) -> ChangeEnvelope {
        let stream = StreamId::try_new(STREAM).unwrap();
        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("producer", value),
                    labels: Arc::from(Vec::<Arc<str>>::new()),
                    effective_from: 0,
                },
                properties: drasi_core::models::ElementPropertyMap::new(),
            },
        };
        let mut envelope =
            GraphChangeCodec::encode_change(change, stream.clone(), sequence, None).unwrap();
        if incarnation > 0 {
            let identity = GraphProducerIdentity::volatile(
                "scope".into(),
                "graph".into(),
                crate::test_fixtures::component_id(613),
                stream,
                incarnation,
            )
            .unwrap();
            GraphProducerProgress::annotate(&mut envelope, &identity, sequence).unwrap();
        }
        envelope
    }

    async fn position(channel: &QosChannel, envelope: &ChangeEnvelope) -> Result<u64, PipeError> {
        Ok(channel.publish(envelope).await?.position().unwrap())
    }

    /// The `(incarnation, sequence)` of every entry the reader receives,
    /// acknowledging each.
    async fn read(channel: &Arc<QosChannel>, count: usize) -> Vec<(u64, u64)> {
        let mut pipe = channel.bind("reader", ReplayGapPolicy::Strict).unwrap();
        let mut receiver = pipe.pipe.take_receiver().unwrap();
        let mut positions = Vec::new();
        for _ in 0..count {
            let (envelope, _, acknowledgement) =
                tokio::time::timeout(Duration::from_secs(3), receiver.receive())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .into_parts();
            positions.push((
                entry_incarnation(&envelope).unwrap(),
                envelope.system().sequence(),
            ));
            acknowledgement
                .unwrap()
                .complete(HandlingOutcome::Handled)
                .await
                .unwrap();
        }
        pipe.control.cancel();
        positions
    }

    /// A producer that restarts without keeping its numbering begins a
    /// higher incarnation, which the persistent channel accepts after what
    /// the earlier process left in it, still delivered; retries are
    /// recognised within each numbering, and a lower incarnation from a live
    /// producer is refused as a clock regression.
    #[tokio::test]
    async fn a_higher_incarnation_begins_a_new_numbering_after_the_journal() {
        let directory = tempfile::tempdir().unwrap();
        let (first, second) = (1_765_000_000_000_000, 1_765_000_100_000_000);
        let channel = open(directory.path()).await;
        assert_eq!(position(&channel, &output(first, 1, "a")).await.unwrap(), 1);
        assert_eq!(position(&channel, &output(first, 2, "b")).await.unwrap(), 2);
        // The same entry sent again is the same position; changed, refused.
        assert_eq!(position(&channel, &output(first, 2, "b")).await.unwrap(), 2);
        assert!(position(&channel, &output(first, 2, "changed"))
            .await
            .is_err());
        assert_eq!(
            channel.recorded_incarnation(&stream()).await.unwrap(),
            first
        );
        channel.shutdown().await.unwrap();
        drop(channel);

        let channel = open(directory.path()).await;
        assert_eq!(
            channel.recorded_incarnation(&stream()).await.unwrap(),
            first
        );
        // The restarted producer numbers from 1 again, in a higher incarnation.
        assert_eq!(
            position(&channel, &output(second, 1, "c")).await.unwrap(),
            3
        );
        assert_eq!(
            position(&channel, &output(second, 1, "c")).await.unwrap(),
            3
        );
        assert_eq!(
            position(&channel, &output(second, 2, "d")).await.unwrap(),
            4
        );
        assert_eq!(
            channel.recorded_incarnation(&stream()).await.unwrap(),
            second
        );
        // A live producer whose clock went back is refused, not dropped.
        let error = position(&channel, &output(first, 3, "e"))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("clock went back"), "{error}");
        // The reader gets both numberings, each entry once, in order.
        assert_eq!(
            read(&channel, 4).await,
            [(first, 1), (first, 2), (second, 1), (second, 2)]
        );
        channel.shutdown().await.unwrap();
    }

    /// An output without a producer marker keeps one numbering across
    /// restarts (a durable producer's resend is recognised); a stamped one
    /// that follows it begins a new numbering.
    #[tokio::test]
    async fn an_unmarked_numbering_is_kept_across_a_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let channel = open(directory.path()).await;
        assert_eq!(position(&channel, &output(0, 1, "a")).await.unwrap(), 1);
        assert_eq!(position(&channel, &output(0, 2, "b")).await.unwrap(), 2);
        channel.shutdown().await.unwrap();
        drop(channel);
        let channel = open(directory.path()).await;
        assert_eq!(position(&channel, &output(0, 2, "b")).await.unwrap(), 2);
        assert!(position(&channel, &output(0, 1, "changed")).await.is_err());
        assert_eq!(position(&channel, &output(7, 1, "c")).await.unwrap(), 3);
        channel.shutdown().await.unwrap();
    }
}
