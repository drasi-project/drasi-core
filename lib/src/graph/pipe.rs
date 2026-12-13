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

pub(in crate::graph) mod bounded;
pub(in crate::graph) mod broadcast;
pub(in crate::graph) mod feedback;
pub(in crate::graph) mod journal_budget;
pub(in crate::graph) mod metrics;
pub(in crate::graph) mod ordered_heap;
pub(in crate::graph) mod qos;
pub(in crate::graph) mod ranked;
pub(in crate::graph) mod retained;
pub(in crate::graph) mod retained_store;
pub(in crate::graph) mod shared_storage;

use std::sync::Arc;

use async_trait::async_trait;

use super::{
    ChangeEnvelope, EnvelopeId, EnvelopeMessage, ExecutionContext, PipeCapabilities,
    PipeMetricsSnapshot,
};

/// Enqueue acceptance ONLY. Not downstream handling, acknowledgement, checkpoint
/// advancement, or durability (unless DurableAcceptance was explicitly negotiated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnqueueReceipt {
    id: EnvelopeId,
    position: Option<u64>,
}

impl EnqueueReceipt {
    /// Providers construct a receipt only after actually accepting the event.
    pub fn new(id: EnvelopeId) -> Self {
        Self { id, position: None }
    }

    pub fn with_position(mut self, position: u64) -> Self {
        self.position = Some(position);
        self
    }

    /// Journal position, distinct from the producer's source or transport sequence.
    pub fn position(&self) -> Option<u64> {
        self.position
    }

    pub fn envelope_id(&self) -> &EnvelopeId {
        &self.id
    }
}

/// Local handling outcome submitted separately to a delivery acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandlingOutcome {
    Handled,
    Failed { reason: String },
}

pub use drasi_contracts::PipeError;

/// Failure to confirm acceptance, returning the immutable event. Volatile failures
/// are definite nonacceptance; durable commit ambiguity is explicitly distinguished.
#[derive(Debug, thiserror::Error)]
#[error("no acceptance receipt: {error}")]
pub struct SendFailure {
    pub envelope: ChangeEnvelope,
    pub execution_context: ExecutionContext,
    #[source]
    pub error: PipeError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptanceState {
    NotAccepted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum InputMergePolicy {
    #[default]
    Arrival,
    /// Choose the earliest currently available stream head, never reorder within
    /// a producer stream or wait for an unavailable source. Untimed heads retain
    /// arrival position and delimit groups of timed heads; this is not a watermark.
    EventTimeAcrossStreams,
}

impl SendFailure {
    pub fn new(message: EnvelopeMessage, error: PipeError) -> Self {
        Self {
            envelope: message.envelope,
            execution_context: message.execution_context,
            error,
        }
    }

    pub fn acceptance(&self) -> AcceptanceState {
        if matches!(self.error, PipeError::AcceptanceUnknown { .. }) {
            AcceptanceState::Unknown
        } else {
            AcceptanceState::NotAccepted
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("batch stopped after {} accepted envelopes: {failed}", accepted.len())]
pub struct BatchSendFailure {
    pub accepted: Vec<EnqueueReceipt>,
    #[source]
    pub failed: SendFailure,
    pub not_attempted: Vec<EnvelopeMessage>,
}

/// One-shot, local-only handling acknowledgement, NOT part of a ChangeEnvelope.
/// Drop is never acknowledgement. Retry, failure, replay, and transaction scope
/// must be supplied by a future provider/host contract, not inferred here.
#[async_trait]
pub trait Acknowledgement: Send + Sync {
    /// Consume this handle to report actual handling. A successful call means
    /// the provider accepted the outcome, not an automatic end-to-end commit.
    async fn complete(
        self: Box<Self>,
        outcome: HandlingOutcome,
    ) -> std::result::Result<(), PipeError>;
}

/// Received event and optional separate local delivery capability.
/// Intentionally not Clone or serializable. A volatile pipe uses no ack handle.
pub struct Delivery {
    envelope: ChangeEnvelope,
    execution_context: ExecutionContext,
    acknowledgement: Option<Box<dyn Acknowledgement>>,
}

impl Delivery {
    pub fn new(
        envelope: ChangeEnvelope,
        acknowledgement: Option<Box<dyn Acknowledgement>>,
    ) -> Self {
        Self {
            envelope,
            execution_context: ExecutionContext::default(),
            acknowledgement,
        }
    }

    pub fn from_message(
        message: EnvelopeMessage,
        acknowledgement: Option<Box<dyn Acknowledgement>>,
    ) -> Self {
        Self {
            envelope: message.envelope,
            execution_context: message.execution_context,
            acknowledgement,
        }
    }

    pub fn with_execution_context(mut self, context: ExecutionContext) -> Self {
        self.execution_context = context;
        self
    }

    pub fn execution_context(&self) -> &ExecutionContext {
        &self.execution_context
    }

    pub fn envelope(&self) -> &ChangeEnvelope {
        &self.envelope
    }

    /// The host retains the handle separately while invoking a reaction or continuous model;
    /// neither processing success nor dropping the handle implicitly completes it.
    pub fn into_parts(
        self,
    ) -> (
        ChangeEnvelope,
        ExecutionContext,
        Option<Box<dyn Acknowledgement>>,
    ) {
        (self.envelope, self.execution_context, self.acknowledgement)
    }
}

/// Enqueue boundary. Concurrent producers have no cross-stream global order.
/// A host serializes sends for a single producer stream in sequence order.
#[async_trait]
pub trait EnvelopeSender: Send + Sync {
    /// Sequential batch acceptance. On error, accepted receipts and the exact
    /// failed/not-attempted envelopes are retained; no batch atomicity is implied.
    async fn send_batch(
        &self,
        envelopes: Vec<ChangeEnvelope>,
    ) -> std::result::Result<Vec<EnqueueReceipt>, BatchSendFailure> {
        self.send_messages(envelopes.into_iter().map(EnvelopeMessage::from).collect())
            .await
    }

    async fn send_messages(
        &self,
        messages: Vec<EnvelopeMessage>,
    ) -> std::result::Result<Vec<EnqueueReceipt>, BatchSendFailure> {
        let mut pending = messages.into_iter();
        let mut accepted = Vec::new();
        for envelope in pending.by_ref() {
            match self.send_message(envelope).await {
                Ok(receipt) => accepted.push(receipt),
                Err(failed) => {
                    return Err(BatchSendFailure {
                        accepted,
                        failed,
                        not_attempted: pending.collect(),
                    })
                }
            }
        }
        Ok(accepted)
    }

    /// Success is acceptance only. Inspect SendFailure::acceptance before retrying:
    /// durable commit failure can be Unknown, never falsely reported as rejected.
    /// Cancellation before a result is also ambiguous.
    /// Receiver drop or runtime closure must wake blocked capacity waiters and
    /// return Closed with their unaccepted envelope, rather than hang indefinitely.
    async fn send(
        &self,
        envelope: ChangeEnvelope,
    ) -> std::result::Result<EnqueueReceipt, SendFailure> {
        self.send_message(envelope.into()).await
    }

    async fn send_message(
        &self,
        message: EnvelopeMessage,
    ) -> std::result::Result<EnqueueReceipt, SendFailure>;
}

/// A subscriber's position in a durable pipe's retained history.
#[async_trait]
pub trait RetainedInput: Send + Sync {
    /// Whether every input after the subscriber's position is still retained.
    async fn retained(&self) -> std::result::Result<bool, PipeError>;

    /// When inputs after the subscriber's position are no longer retained,
    /// move the subscriber to the pipe's head and return that cut as the
    /// watermark of the fresh snapshot the subscriber reads next. Only a subscriber
    /// that rebuilds its state from that snapshot may do this.
    async fn skip_unretained(
        &self,
    ) -> std::result::Result<Option<super::BootstrapWatermark>, PipeError>;
}

/// The retained histories of a component's data inputs at one activation.
#[derive(Clone, Default)]
pub struct RetainedInputs(Vec<Arc<dyn RetainedInput>>);

impl RetainedInputs {
    pub fn new(inputs: Vec<Arc<dyn RetainedInput>>) -> Self {
        Self(inputs)
    }

    /// Whether every input still retains what follows its subscriber's position.
    pub async fn retained(&self) -> std::result::Result<bool, PipeError> {
        for input in &self.0 {
            if !input.retained().await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Move every input that lost history to its head; returns those cuts.
    pub async fn skip_unretained(
        &self,
    ) -> std::result::Result<Vec<super::BootstrapWatermark>, PipeError> {
        let mut cuts = Vec::new();
        for input in &self.0 {
            cuts.extend(input.skip_unretained().await?);
        }
        Ok(cuts)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for RetainedInputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RetainedInputs")
            .field(&self.0.len())
            .finish()
    }
}

/// Single-subscriber boundary. The negotiated FIFO guarantee follows producer
/// sequence, never wall-clock timestamps.
#[async_trait]
pub trait EnvelopeReceiver: Send + Sync {
    /// The subscriber's position in a durable retained history, when the pipe
    /// can lose history the subscriber has not read.
    fn retained_input(&self) -> Option<Arc<dyn RetainedInput>> {
        None
    }

    fn supports_batch_receive(&self) -> bool {
        false
    }

    /// Optional bounded lease collection. Providers retain any partially
    /// collected deliveries on the receiver across cancellation. Empty means
    /// closed and drained, never a temporarily empty queue.
    async fn receive_batch(
        &mut self,
        _limits: super::ReactionBatching,
        _port: &super::PortId,
    ) -> std::result::Result<Vec<Delivery>, PipeError> {
        Err(PipeError::Backend(anyhow::anyhow!(
            "receiver does not support batch leases"
        )))
    }

    /// Drain an interrupted collection without waiting, for host quiescence.
    fn take_pending_batch(&mut self) -> std::result::Result<Vec<Delivery>, PipeError> {
        Err(PipeError::Backend(anyhow::anyhow!(
            "receiver does not support batch leases"
        )))
    }

    /// None means closed and drained, not temporarily empty. Cancellation must
    /// not silently acknowledge or discard an event removed from a volatile queue;
    /// durable providers retain responsibility until their negotiated completion.
    /// Dropping all senders or runtime closure must wake a waiting receiver;
    /// drain accepted events before returning None on a graceful close.
    async fn receive(&mut self) -> std::result::Result<Option<Delivery>, PipeError>;
}

pub(crate) mod batching;

/// In-process pipe interface. The graph validates capabilities/requirements
/// before starting components; [`super::BoundedPipe`] supplies volatile delivery.
pub trait Pipe: Send + Sync {
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        None
    }
    fn capabilities(&self) -> &PipeCapabilities;
    fn sender(&self) -> Arc<dyn EnvelopeSender>;
    /// Transfer the single receiver to its owning task; subsequent calls fail.
    fn take_receiver(&mut self) -> std::result::Result<Box<dyn EnvelopeReceiver>, PipeError>;
}

#[cfg(test)]
pub(super) fn test_envelope(sequence: u64) -> ChangeEnvelope {
    let schema = super::GraphChangeCodec::schema();
    ChangeEnvelope::new(
        super::EnvelopeId::try_new(
            "test",
            bytes::Bytes::copy_from_slice(&sequence.to_be_bytes()),
        )
        .expect("envelope ID"),
        super::ChangeSet::try_new(
            super::ChangeSetId::try_new(
                "test",
                bytes::Bytes::copy_from_slice(&sequence.to_be_bytes()),
            )
            .expect("change-set ID"),
            schema.descriptor().clone(),
            vec![],
        )
        .expect("empty change set"),
        super::SystemMetadata::new(
            super::StreamId::try_new("test/out").expect("stream"),
            sequence,
        )
        .with_timestamp(chrono::DateTime::from_timestamp(1, 0).expect("timestamp")),
    )
}

#[cfg(test)]
mod foundation_tests {
    use super::*;

    struct Defaults(super::super::BoundedPipe);
    impl Pipe for Defaults {
        fn capabilities(&self) -> &PipeCapabilities {
            self.0.capabilities()
        }
        fn sender(&self) -> Arc<dyn EnvelopeSender> {
            self.0.sender()
        }
        fn take_receiver(&mut self) -> Result<Box<dyn EnvelopeReceiver>, PipeError> {
            self.0.take_receiver()
        }
    }
    #[async_trait]
    impl super::super::PipeControl for Defaults {
        fn close(&self) {
            self.0.control().close();
        }
        fn cancel(&self) {
            self.0.control().cancel();
        }
    }

    #[tokio::test]
    async fn default_observation_never_claims_metrics_or_a_proven_drain() {
        use super::super::PipeControl;
        let pipe = Defaults(super::super::BoundedPipe::new(1).expect("pipe"));
        assert!(Pipe::metrics(&pipe).is_none());
        assert!(PipeControl::metrics(&pipe).is_none());
        assert!(matches!(pipe.is_idle().await, Err(PipeError::Backend(_))));
    }
}
