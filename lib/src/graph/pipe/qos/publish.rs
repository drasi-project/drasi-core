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
            } else if state
                .metadata
                .producer_sequence
                .is_some_and(|saved| sequence <= saved)
            {
                if let Some(position) = self.retained_sequence(&mut state, sequence).await? {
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
            if let (Some(replay), Some(candidate)) = (&mut metadata.replay, &replay_candidate) {
                replay.record(candidate, position);
            }
            let _wake = WakeOnDrop(&self.changed);
            self.persist(&metadata, Some((position, envelope, retain_from)))
                .await?;
            state.append_committed(position, message.clone(), retain_from, budget);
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
