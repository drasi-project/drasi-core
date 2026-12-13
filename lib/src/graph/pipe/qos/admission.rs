// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Opt-in client admission into the same journal and subscriber obligations as
//! the outgoing QoS pipes. No second WAL, queue or pruning worker is created.

use super::*;
use drasi_core::interface::FailureMode;
use sha2::{Digest, Sha256};

pub(super) const MAX_METADATA_BYTES: usize = 4 * 1024 * 1024;

pub use drasi_contracts::AdmissionRejection;

/// Bounds apply to one channel, not to an unbounded set of client names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionOptions {
    pub construction_scope: String,
    pub graph_id: String,
    pub component_id: ComponentId,
    pub failure_scope: FailureMode,
    pub max_producers: NonZeroUsize,
    pub receipts_per_producer: NonZeroUsize,
}

impl AdmissionOptions {
    pub(super) fn validate_channel(
        &self,
        definition: &QosChannelDefinition,
    ) -> Result<(), PipeError> {
        self.validate()?;
        bounded_identifier(definition.stream.as_str())?;
        if !definition.durable {
            return Err(backend(
                "client admission requires a persistent QoS channel",
            ));
        }
        if definition.retention != RetentionPolicy::Backpressure {
            return Err(backend(
                "client admission never drops an accepted write: its journal needs backpressure retention, which refuses a submission while the journal is full",
            ));
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), PipeError> {
        drasi_contracts::data::validate_identifier("admission scope", &self.construction_scope)?;
        drasi_contracts::data::validate_identifier("admission graph", &self.graph_id)?;
        for value in [&self.construction_scope, &self.graph_id, self.component_id.as_str()] {
            bounded_identifier(value)?;
        }
        if self.max_producers.get() > 1024
            || self.receipts_per_producer.get() > 1024
            || self
                .max_producers
                .get()
                .saturating_mul(self.receipts_per_producer.get())
                > 16_384
        {
            return Err(backend("admission supports at most 1024 producers, 1024 receipts per producer and 16384 total receipts"));
        }
        Ok(())
    }
}

pub(super) fn bounded_identifier(value: &str) -> Result<(), PipeError> {
    if value.len() > 256 {
        Err(AdmissionRejection::IdentifierTooLong.into())
    } else {
        Ok(())
    }
}

pub use drasi_contracts::{AdmissionReceipt, ProducerSession, ProducerStatus};

struct WakeIfFenced<'a>(&'a QosChannel);

impl Drop for WakeIfFenced<'_> {
    fn drop(&mut self) {
        if self.0.check().is_err() {
            self.0.changed.notify_waiters();
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    pub(super) digest: [u8; 32],
    pub(super) position: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Producer {
    epoch: u64,
    head: u64,
    last_position: u64,
    receipts: BTreeMap<u64, Receipt>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AdmissionState {
    version: u32,
    options: AdmissionOptions,
    identity: GraphProducerIdentity,
    epoch: u64,
    producers: BTreeMap<ComponentId, Producer>,
}

impl AdmissionState {
    pub(super) fn new(
        options: AdmissionOptions,
        definition: &QosChannelDefinition,
    ) -> Result<Self, PipeError> {
        options.validate_channel(definition)?;
        let identity = GraphProducerIdentity::new(
            options.construction_scope.clone(),
            options.graph_id.clone(),
            options.component_id.clone(),
            definition.stream.clone(),
            true,
        )
        .map_err(PipeError::Backend)?;
        Ok(Self {
            version: 1,
            options,
            identity,
            epoch: 0,
            producers: BTreeMap::new(),
        })
    }

    pub(super) fn options(&self) -> &AdmissionOptions {
        &self.options
    }

    pub(super) fn identity(&self) -> &GraphProducerIdentity {
        &self.identity
    }

    pub(super) fn failure_scope(&self) -> FailureMode {
        self.options.failure_scope
    }

    pub(super) fn validate_entry(
        &self,
        position: u64,
        envelope: &ChangeEnvelope,
    ) -> Result<(), PipeError> {
        let progress =
            GraphProducerProgress::from_envelope(envelope).map_err(PipeError::Backend)?;
        let id = EnvelopeId::try_new(
            format!("admission:{}", self.identity.incarnation()),
            Bytes::copy_from_slice(&position.to_be_bytes()),
        )?;
        if !progress.is_some_and(|progress| {
            progress.identity() == &self.identity && progress.sequence() == position
        }) || envelope.system().sequence() != position
            || envelope.id() != &id
        {
            return Err(backend(
                "admission journal contains inconsistent producer progress",
            ));
        }
        Ok(())
    }

    pub(super) fn validate(
        &self,
        definition: &QosChannelDefinition,
        head: u64,
    ) -> Result<(), PipeError> {
        self.options.validate()?;
        bounded_identifier(definition.stream.as_str())?;
        self.identity.validate().map_err(PipeError::Backend)?;
        if self.version != 1
            || !definition.durable
            || self.identity.stream() != &definition.stream
            || !self.identity.persistent()
            || self.identity.construction_scope() != self.options.construction_scope
            || self.identity.graph_id() != self.options.graph_id
            || self.identity.component_id() != &self.options.component_id
            || self.producers.len() > self.options.max_producers.get()
        {
            return Err(backend(
                "admission identity, bounds or journal configuration changed",
            ));
        }
        let mut epochs = std::collections::BTreeSet::new();
        let mut positions = std::collections::BTreeSet::new();
        let mut accepted = 0u64;
        for (name, producer) in &self.producers {
            bounded_identifier(name.as_str())?;
            accepted = accepted
                .checked_add(producer.head)
                .filter(|accepted| *accepted <= head)
                .ok_or_else(|| backend("admission producer totals exceed the journal head"))?;
            let count = producer
                .head
                .min(self.options.receipts_per_producer.get() as u64);
            if producer.epoch == 0
                || producer.epoch > self.epoch
                || !epochs.insert(producer.epoch)
                || producer.last_position > head
                || producer.head > producer.last_position
                || producer.receipts.len() as u64 != count
                || (producer.head == 0) != (producer.last_position == 0)
            {
                return Err(backend("admission producer progress is inconsistent"));
            }
            let mut previous = 0;
            for (offset, (sequence, receipt)) in producer.receipts.iter().enumerate() {
                if *sequence != producer.head - count + 1 + offset as u64
                    || receipt.position == 0
                    || receipt.position > producer.last_position
                    || receipt.position <= previous
                    || *sequence > receipt.position
                    || !positions.insert(receipt.position)
                {
                    return Err(backend("admission receipt history is inconsistent"));
                }
                previous = receipt.position;
            }
            if previous != producer.last_position {
                return Err(backend("admission receipt head is inconsistent"));
            }
        }
        Ok(())
    }

    fn session(&self, producer: &ComponentId) -> Result<ProducerSession, PipeError> {
        let state = self
            .producers
            .get(producer)
            .ok_or(AdmissionRejection::SessionExpired)?;
        Ok(ProducerSession {
            incarnation: self.identity.incarnation(),
            producer: producer.clone(),
            epoch: state.epoch,
        })
    }

    fn producer(&self, session: &ProducerSession) -> Result<&Producer, PipeError> {
        if &self.session(&session.producer)? != session {
            return Err(AdmissionRejection::SessionExpired.into());
        }
        Ok(&self.producers[&session.producer])
    }
}

impl QosChannel {
    /// Configure durable client acceptance before accepting the first event.
    /// Reopen must supply exactly the persisted options; no silent downgrade.
    pub async fn enable_admission(&self, options: AdmissionOptions) -> Result<(), PipeError> {
        options.validate_channel(&self.definition)?;

        self.durability
            .require(options.failure_scope)
            .map_err(|error| PipeError::Backend(error.into()))?;
        let mut state = self.state.lock().await;
        self.check()?;
        if state.metadata.replay.is_some() {
            return Err(backend(
                "client admission and output replay tracking are mutually exclusive",
            ));
        }
        if let Some(admission) = &state.metadata.admission {
            return if admission.options == options {
                Ok(())
            } else {
                Err(backend("admission options differ from persisted settings"))
            };
        }
        if state.metadata.head != 0 {
            return Err(backend(
                "admission must be configured before the first channel event",
            ));
        }
        let mut metadata = state.metadata.clone();
        metadata.admission = Some(AdmissionState::new(options, &self.definition)?);
        self.persist(&metadata, None).await?;
        state.publish_metadata(metadata);
        Ok(())
    }

    /// Registration is idempotent by producer UUID while that session is active.
    /// Retired UUIDs can be registered again, but the persisted epoch never repeats.
    pub async fn register_producer(
        &self,
        producer: ComponentId,
    ) -> Result<ProducerSession, PipeError> {
        bounded_identifier(producer.as_str())?;
        let mut state = self.state.lock().await;
        self.check()?;
        let mut metadata = state.metadata.clone();
        let admission = metadata
            .admission
            .as_mut()
            .ok_or(AdmissionRejection::NotEnabled)?;
        if admission.producers.contains_key(&producer) {
            return admission.session(&producer);
        }
        if admission.producers.len() >= admission.options.max_producers.get() {
            return Err(PipeError::CapacityExhausted);
        }
        admission.epoch = admission
            .epoch
            .checked_add(1)
            .ok_or_else(|| backend("producer epochs exhausted"))?;
        admission.producers.insert(
            producer.clone(),
            Producer {
                epoch: admission.epoch,
                head: 0,
                last_position: 0,
                receipts: BTreeMap::new(),
            },
        );
        let session = admission.session(&producer)?;
        let _wake = WakeIfFenced(self);
        self.persist(&metadata, None).await?;
        state.metadata = metadata;
        Ok(session)
    }

    pub async fn producer_status(
        &self,
        session: &ProducerSession,
    ) -> Result<ProducerStatus, PipeError> {
        let state = self.state.lock().await;
        self.check()?;
        let admission = state
            .metadata
            .admission
            .as_ref()
            .ok_or(AdmissionRejection::NotEnabled)?;
        let producer = admission.producer(session)?;
        Ok(ProducerStatus {
            session: session.clone(),
            next_sequence: producer.head.checked_add(1),
            earliest_receipt: producer.receipts.keys().next().copied(),
        })
    }

    /// Retires a producer session.
    ///
    /// Retiring never drops pending subscriber obligations. Tokens returned
    /// before retirement stay invalid even if the producer UUID is reused later.
    pub async fn retire_producer(&self, session: &ProducerSession) -> Result<(), PipeError> {
        let mut state = self.state.lock().await;
        self.check()?;
        let mut metadata = state.metadata.clone();
        let admission = metadata
            .admission
            .as_mut()
            .ok_or(AdmissionRejection::NotEnabled)?;
        let producer = admission.producer(session)?;
        if metadata
            .cursors
            .values()
            .any(|cursor| !cursor.retired && cursor.position < producer.last_position)
        {
            return Err(AdmissionRejection::PendingObligations.into());
        }
        admission.producers.remove(&session.producer);
        let _wake = WakeOnDrop(&self.changed);
        self.persist(&metadata, None).await?;
        state.metadata = metadata;
        Ok(())
    }

    /// Look up a potentially lost response. None means this sequence is exactly
    /// the next unaccepted input. Older expired requests and gaps are errors.
    pub async fn admission_receipt(
        &self,
        session: &ProducerSession,
        sequence: u64,
    ) -> Result<Option<AdmissionReceipt>, PipeError> {
        let state = self.state.lock().await;
        self.check()?;
        let admission = state
            .metadata
            .admission
            .as_ref()
            .ok_or(AdmissionRejection::NotEnabled)?;
        let producer = admission.producer(session)?;
        if let Some(receipt) = producer.receipts.get(&sequence) {
            return Ok(Some(AdmissionReceipt {
                session: session.clone(),
                sequence,
                position: receipt.position,
            }));
        }
        if producer.head.checked_add(1) == Some(sequence) {
            return Ok(None);
        }
        Err(if sequence > 0 && sequence <= producer.head {
            AdmissionRejection::ReceiptExpired(sequence)
        } else {
            AdmissionRejection::Sequence {
                received: sequence,
                expected: producer.head.checked_add(1),
            }
        }
        .into())
    }

    /// Atomically commit input, its retry receipt and every subscriber obligation.
    /// Full capacity or another admission in progress returns an explicit failure,
    /// not an additional hidden request queue. After an uncertain commit the
    /// channel is fenced until shutdown/reconstruction and receipt lookup.
    pub async fn admit(
        &self,
        session: &ProducerSession,
        sequence: u64,
        input: &ChangeEnvelope,
    ) -> Result<AdmissionReceipt, PipeError> {
        self.admit_message(session, sequence, &input.clone().into())
            .await
    }

    pub async fn admit_message(
        &self,
        session: &ProducerSession,
        sequence: u64,
        message: &EnvelopeMessage,
    ) -> Result<AdmissionReceipt, PipeError> {
        self.admit_validated(session, sequence, message, &[], |_| Ok(()))
            .await
    }

    /// [`Self::admit_message`] that also commits component state mutations in
    /// the same transaction as the input. A retained retry returns the
    /// original receipt without applying `state` again.
    pub async fn admit_message_with_state(
        &self,
        session: &ProducerSession,
        sequence: u64,
        message: &EnvelopeMessage,
        state: &[crate::graph::StateMutation],
    ) -> Result<AdmissionReceipt, PipeError> {
        self.admit_validated(session, sequence, message, state, |_| Ok(()))
            .await
    }

    pub(super) async fn admit_validated(
        &self,
        session: &ProducerSession,
        sequence: u64,
        message: &EnvelopeMessage,
        state_mutations: &[crate::graph::StateMutation],
        validate: impl FnOnce(&ChangeEnvelope) -> anyhow::Result<()> + Send,
    ) -> Result<AdmissionReceipt, PipeError> {
        let state = self
            .state
            .try_lock()
            .map_err(|_| AdmissionRejection::Busy)?;
        self.admit_locked(state, session, sequence, message, state_mutations, validate)
            .await
    }

    pub(super) async fn lock_admission(
        &self,
    ) -> Result<tokio::sync::MutexGuard<'_, State>, PipeError> {
        let lock = self.state.lock();
        tokio::pin!(lock);
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            self.check()?;
            tokio::select! {
                state = &mut lock => return Ok(state),
                result = self.wait_changed(changed) => result?,
            }
        }
    }

    pub(super) async fn admit_locked(
        &self,
        mut state: tokio::sync::MutexGuard<'_, State>,
        session: &ProducerSession,
        sequence: u64,
        message: &EnvelopeMessage,
        state_mutations: &[crate::graph::StateMutation],
        validate: impl FnOnce(&ChangeEnvelope) -> anyhow::Result<()> + Send,
    ) -> Result<AdmissionReceipt, PipeError> {
        let input = &message.envelope;
        drasi_contracts::component::state::validate_mutations(state_mutations)
            .map_err(|error| PipeError::Backend(error.into()))?;
        self.check()?;
        let storage = self
            .storage()?
            .ok_or_else(|| backend("client admission requires persistent storage"))?;
        let admission = state
            .metadata
            .admission
            .as_ref()
            .ok_or(AdmissionRejection::NotEnabled)?;
        self.durability
            .require(admission.options.failure_scope)
            .map_err(|error| PipeError::Backend(error.into()))?;
        let producer = admission.producer(session)?;
        let digest: [u8; 32] = Sha256::digest(
            storage
                .codec
                .encode(input)
                .map_err(|error| PipeError::Backend(error.into()))?,
        )
        .into();
        if let Some(saved) = producer.receipts.get(&sequence) {
            if saved.digest != digest {
                return Err(AdmissionRejection::PayloadConflict(sequence).into());
            }
            return Ok(AdmissionReceipt {
                session: session.clone(),
                sequence,
                position: saved.position,
            });
        }
        if producer.head.checked_add(1) != Some(sequence) {
            return Err(if sequence > 0 && sequence <= producer.head {
                AdmissionRejection::ReceiptExpired(sequence)
            } else {
                AdmissionRejection::Sequence {
                    received: sequence,
                    expected: producer.head.checked_add(1),
                }
            }
            .into());
        }
        if !state
            .metadata
            .cursors
            .values()
            .any(|cursor| !cursor.retired)
        {
            return Err(backend(
                "admission requires at least one active subscriber obligation",
            ));
        }
        let position = state
            .metadata
            .head
            .checked_add(1)
            .ok_or_else(|| backend("admission journal sequence exhausted"))?;
        let mut system = SystemMetadata::new(self.definition.stream.clone(), position)
            .with_ordering(input.system().ordering());
        if let Some(timestamp) = input.system().timestamp() {
            system = system.with_timestamp(timestamp);
        }
        if let Some(position) = input.system().source_position() {
            system = system.with_source_position(position.clone());
        }
        if let Some(control) = input.system().control() {
            system = system.with_control(control.clone());
        }
        let mut envelope = input.derive(
            EnvelopeId::try_new(
                format!("admission:{}", admission.identity.incarnation()),
                Bytes::copy_from_slice(&position.to_be_bytes()),
            )?,
            input.changes().clone(),
            system,
        );
        GraphProducerProgress::annotate(&mut envelope, &admission.identity, position)
            .map_err(PipeError::Backend)?;
        validate(&envelope).map_err(PipeError::Backend)?;
        let (retain_from, budget) = state.prepare_append(&self.definition, &envelope)?;
        let mut metadata = state.metadata.clone();
        metadata.head = position;
        metadata.producer_sequence = Some(position);
        let admission = metadata.admission.as_mut().context("validated admission")?;
        let producer = admission
            .producers
            .get_mut(&session.producer)
            .context("validated producer")?;
        producer.head = sequence;
        producer.last_position = position;
        producer
            .receipts
            .insert(sequence, Receipt { digest, position });
        while producer.receipts.len() > admission.options.receipts_per_producer.get() {
            producer.receipts.pop_first();
        }
        let _wake = WakeOnDrop(&self.changed);
        self.persist_with_state(
            &metadata,
            Some((position, &envelope, retain_from)),
            state_mutations,
        )
        .await?;
        state.append_committed(
            position,
            EnvelopeMessage::new(envelope, message.execution_context.clone()),
            retain_from,
            budget,
        );
        state.publish_metadata(metadata);
        Ok(AdmissionReceipt {
            session: session.clone(),
            sequence,
            position,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(producers: usize, receipts: usize) -> AdmissionOptions {
        AdmissionOptions {
            construction_scope: "scope".into(),
            graph_id: "graph".into(),
            component_id: crate::test_fixtures::component_id(1),
            failure_scope: FailureMode::ProcessRestart,
            max_producers: NonZeroUsize::new(producers).unwrap(),
            receipts_per_producer: NonZeroUsize::new(receipts).unwrap(),
        }
    }

    #[test]
    fn admission_limits_accept_exact_boundaries_and_reject_the_next_value() {
        for (producers, receipts) in [(1024, 16), (16, 1024), (128, 128)] {
            options(producers, receipts).validate().unwrap();
            assert!(options(producers + 1, receipts).validate().is_err());
            assert!(options(producers, receipts + 1).validate().is_err());
        }
        let mut definition = options(1, 1);
        definition.graph_id = "g".repeat(256);
        definition.validate().unwrap();
        definition.graph_id.push('g');
        assert!(definition.validate().is_err());
    }

    #[test]
    fn admission_refuses_a_journal_that_could_drop_an_accepted_write() {
        let definition = |durable, retention| QosChannelDefinition {
            stream: StreamId::try_new("source/out").unwrap(),
            capacity: NonZeroUsize::new(4).unwrap(),
            durable,
            retention,
        };
        let options = options(1, 1);
        options
            .validate_channel(&definition(true, RetentionPolicy::Backpressure))
            .unwrap();
        for (durable, retention, refusal) in [
            (
                true,
                RetentionPolicy::PruneOldest,
                "never drops an accepted write",
            ),
            (
                false,
                RetentionPolicy::Backpressure,
                "persistent QoS channel",
            ),
        ] {
            let error = options
                .validate_channel(&definition(durable, retention))
                .unwrap_err();
            assert!(error.to_string().contains(refusal), "{error}");
            assert!(AdmissionState::new(options.clone(), &definition(durable, retention)).is_err());
        }
    }

    #[test]
    fn maximum_receipt_ledger_fits_the_serialized_metadata_budget() {
        let definition = QosChannelDefinition {
            stream: StreamId::try_new("source/out").unwrap(),
            capacity: NonZeroUsize::new(1).unwrap(),
            durable: true,
            retention: RetentionPolicy::Backpressure,
        };
        let identity = GraphProducerIdentity::new(
            "scope".into(),
            "graph".into(),
            crate::test_fixtures::component_id(1),
            definition.stream.clone(),
            true,
        )
        .unwrap();
        let producers = (0..1024)
            .map(|index| {
                let head = u64::MAX / 1024;
                let last_position = u64::MAX - (1023 - index) * 16;
                (
                    crate::test_fixtures::component_id(u128::from(index) + 1),
                    Producer {
                        epoch: index + 1,
                        head,
                        last_position,
                        receipts: (0..16)
                            .map(|offset| {
                                (
                                    head - offset,
                                    Receipt {
                                        digest: [255; 32],
                                        position: last_position - offset,
                                    },
                                )
                            })
                            .collect(),
                    },
                )
            })
            .collect();
        let admission = AdmissionState {
            version: 1,
            options: options(1024, 16),
            identity,
            epoch: 1024,
            producers,
        };
        admission.validate(&definition, u64::MAX).unwrap();
        let mut metadata = initial(&definition);
        assert!(!serde_json::to_value(&metadata)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("admission"));
        metadata.admission = Some(admission);
        metadata.head = u64::MAX;
        metadata.producer_sequence = Some(u64::MAX);
        let size = serde_json::to_vec(&metadata).unwrap().len();
        assert!(
            size <= MAX_METADATA_BYTES,
            "maximum receipt ledger used {size} bytes"
        );
    }
}
