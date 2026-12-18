// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A late subscriber's volatile suffix. Capture starts before its state
//! read; the first live receive drains through the *original* pipe, after
//! installation. Durable pipes keep their own acceptance and replay protocol.

use crate::graph::{
    BinaryEnvelopeCodec, BootstrapWindowLimits, Delivery, EnqueueReceipt, EnvelopeMessage,
    EnvelopeReceiver, EnvelopeSender, PipeControl, PipeError, PipeMetricsSnapshot, PortId,
    ReactionBatching, SendFailure,
};
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Loading,
    Live,
    Gap,
    Cancelled,
}

#[derive(Debug, thiserror::Error)]
#[error("data edge {edge} while subscribing: bootstrap live suffix exceeded its {count}-envelope or {bytes}-byte limit; the next start reads a new starting state")]
pub(in crate::graph) struct WindowGap {
    edge: usize,
    count: usize,
    bytes: usize,
}

#[derive(Default)]
struct Held {
    queue: VecDeque<(EnvelopeMessage, usize)>,
    bytes: usize,
    closing: bool,
}

pub(in crate::graph) struct Window {
    edge: usize,
    phase: watch::Sender<Phase>,
    held: Mutex<Held>,
    limits: BootstrapWindowLimits,
    changed: watch::Sender<()>,
    pipe: Arc<dyn PipeControl>,
}

impl Window {
    pub(in crate::graph) fn new(
        edge: usize,
        limits: BootstrapWindowLimits,
        changed: watch::Sender<()>,
        pipe: Arc<dyn PipeControl>,
    ) -> Arc<Self> {
        Arc::new(Self {
            edge,
            phase: watch::channel(Phase::Loading).0,
            held: Mutex::default(),
            limits,
            changed,
            pipe,
        })
    }

    pub(in crate::graph) fn endpoints(
        self: &Arc<Self>,
        sender: Arc<dyn EnvelopeSender>,
        receiver: Box<dyn EnvelopeReceiver>,
    ) -> (Arc<dyn EnvelopeSender>, Box<dyn EnvelopeReceiver>) {
        (
            Arc::new(Sender {
                window: self.clone(),
                inner: sender.clone(),
            }),
            Box::new(Receiver {
                window: self.clone(),
                sender,
                inner: receiver,
            }),
        )
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock_recover()
    }

    fn gap(&self) -> WindowGap {
        WindowGap {
            edge: self.edge,
            count: self.limits.max_envelopes.get(),
            bytes: self.limits.max_bytes.get(),
        }
    }

    pub(in crate::graph) fn check(&self) -> Result<(), WindowGap> {
        if *self.phase.borrow() == Phase::Gap {
            Err(self.gap())
        } else {
            Ok(())
        }
    }

    /// Captures the live suffix again as a start begins. That start reads a
    /// new starting state with a new cut, so a suffix that overflowed before
    /// an earlier read's cut (a gap) is captured again from here, within the
    /// same limits; what the gap dropped is in the new starting state.
    pub(in crate::graph) fn arm(&self) {
        let mut held = self.held();
        let phase = *self.phase.borrow();
        if !held.closing && matches!(phase, Phase::Live | Phase::Gap) {
            held.queue.clear();
            held.bytes = 0;
            self.phase.send_replace(Phase::Loading);
            self.changed.send_replace(());
        }
    }

    fn capture(&self, message: &EnvelopeMessage) -> Result<bool, PipeError> {
        let mut held = self.held();
        if held.closing {
            return Err(PipeError::Closed);
        }
        let phase = *self.phase.borrow();
        match phase {
            Phase::Live => return Ok(false),
            Phase::Cancelled => return Err(PipeError::Closed),
            Phase::Gap => return Err(PipeError::Backend(self.gap().into())),
            Phase::Loading => (),
        }
        let size = BinaryEnvelopeCodec::encoded_size(&message.envelope)
            .map_err(|error| PipeError::Backend(error.into()))?;
        if held.queue.len() >= self.limits.max_envelopes.get()
            || size > self.limits.max_bytes.get().saturating_sub(held.bytes)
        {
            held.queue.clear();
            held.bytes = 0;
            self.phase.send_replace(Phase::Gap);
            self.changed.send_replace(());
            return Err(PipeError::Backend(self.gap().into()));
        }
        held.queue.push_back((message.clone(), size));
        held.bytes += size;
        Ok(true)
    }

    async fn flush(&self, sender: &dyn EnvelopeSender) -> Result<(), PipeError> {
        loop {
            let message = {
                let held = self.held();
                let phase = *self.phase.borrow();
                match phase {
                    Phase::Cancelled => return Err(PipeError::Closed),
                    Phase::Gap => return Err(PipeError::Backend(self.gap().into())),
                    Phase::Live => return Ok(()),
                    Phase::Loading => (),
                }
                let Some((head, _)) = held.queue.front() else {
                    self.phase.send_replace(Phase::Live);
                    if held.closing {
                        self.pipe.close();
                    }
                    return Ok(());
                };
                head.clone()
            };
            // Only wrap known cancellation-safe volatile senders. Keep the
            // head until acceptance; a cancelled receive can resume this flush.
            sender
                .send_message(message)
                .await
                .map_err(|failure| failure.error)?;
            let mut held = self.held();
            if let Some((_, size)) = held.queue.pop_front() {
                held.bytes -= size;
            }
        }
    }
}

#[async_trait]
impl PipeControl for Window {
    fn close(&self) {
        let mut held = self.held();
        held.closing = true;
        if held.queue.is_empty() {
            self.pipe.close();
        }
    }
    fn cancel(&self) {
        let mut held = self.held();
        *held = Held {
            closing: true,
            ..Default::default()
        };
        self.phase.send_replace(Phase::Cancelled);
        self.pipe.cancel();
    }
    async fn is_idle(&self) -> Result<bool, PipeError> {
        if !self.held().queue.is_empty() {
            return Ok(false);
        }
        self.pipe.is_idle().await
    }
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        self.pipe.metrics()
    }
    fn observations(&self) -> Option<Arc<crate::observability::QueueObservations>> {
        self.pipe.observations()
    }
}

struct Sender {
    window: Arc<Window>,
    inner: Arc<dyn EnvelopeSender>,
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.window.close();
    }
}

#[async_trait]
impl EnvelopeSender for Sender {
    async fn send_message(&self, message: EnvelopeMessage) -> Result<EnqueueReceipt, SendFailure> {
        let mut phase = self.window.phase.subscribe();
        loop {
            match self.window.capture(&message) {
                Ok(true) => return Ok(EnqueueReceipt::new(message.envelope.id().clone())),
                Err(error) => return Err(SendFailure::new(message, error)),
                Ok(false) => (),
            }
            tokio::select! {
                biased;
                _ = phase.wait_for(|p| *p != Phase::Live) => continue,
                result = self.inner.send_message(message.clone()) => return result,
            }
        }
    }
}

struct Receiver {
    window: Arc<Window>,
    sender: Arc<dyn EnvelopeSender>,
    inner: Box<dyn EnvelopeReceiver>,
}

#[async_trait]
impl EnvelopeReceiver for Receiver {
    fn retained_input(&self) -> Option<Arc<dyn crate::graph::RetainedInput>> {
        self.inner.retained_input()
    }
    async fn receive(&mut self) -> Result<Option<Delivery>, PipeError> {
        let phase = *self.window.phase.borrow();
        if phase == Phase::Live {
            return self.inner.receive().await;
        }
        let mut changes = self.window.phase.subscribe();
        let receive = self.inner.receive();
        tokio::pin!(receive);
        tokio::select! {
            biased;
            _ = changes.wait_for(|p| matches!(p, Phase::Gap | Phase::Cancelled)) => {
                self.window.check().map_err(|error| PipeError::Backend(error.into()))?;
                return Err(PipeError::Closed);
            }
            result = self.window.flush(self.sender.as_ref()) => result?,
            result = &mut receive => return result,
        }
        receive.await
    }

    fn supports_batch_receive(&self) -> bool {
        *self.window.phase.borrow() == Phase::Live && self.inner.supports_batch_receive()
    }
    async fn receive_batch(
        &mut self,
        limits: ReactionBatching,
        port: &PortId,
    ) -> Result<Vec<Delivery>, PipeError> {
        self.inner.receive_batch(limits, port).await
    }
    fn take_pending_batch(&mut self) -> Result<Vec<Delivery>, PipeError> {
        self.inner.take_pending_batch()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{
        BoundedPipeConfig, ChangeEnvelope, ExecutionContext, GraphChangeCodec, PipeProvider,
        StreamId,
    };
    use std::num::NonZeroUsize;

    fn message(sequence: u64) -> EnvelopeMessage {
        let stream = StreamId::try_new("source/out").expect("stream");
        let envelope: ChangeEnvelope =
            GraphChangeCodec::encode_changes(&[], stream, sequence, None).expect("envelope");
        EnvelopeMessage::new(envelope, ExecutionContext::default())
    }

    #[tokio::test]
    async fn a_new_start_captures_again_a_suffix_that_overflowed_before_its_cut(
    ) -> anyhow::Result<()> {
        let mut lane = BoundedPipeConfig { capacity: 8 }.create()?;
        let inner = lane.pipe.take_receiver()?;
        let window = Window::new(
            0,
            BootstrapWindowLimits {
                max_envelopes: NonZeroUsize::MIN,
                max_bytes: NonZeroUsize::new(1 << 20).expect("bytes"),
            },
            watch::channel(()).0,
            lane.control.clone(),
        );
        let (sender, mut receiver) = window.endpoints(lane.pipe.sender(), inner);
        sender
            .send_message(message(1))
            .await
            .map_err(|failure| failure.error)?;
        assert!(sender.send_message(message(2)).await.is_err());
        assert!(window.check().is_err(), "the overflow is a gap");
        assert_eq!(
            crate::graph::component::lifecycle::operation_failure_disposition(
                &anyhow::Error::new(window.gap()).context("start")
            ),
            crate::graph::FailureDisposition::Retryable,
            "the next start reads a new starting state"
        );
        window.arm();
        window.check()?;
        sender
            .send_message(message(3))
            .await
            .map_err(|failure| failure.error)?;
        let delivery = receiver.receive().await?.expect("the captured suffix");
        assert_eq!(
            delivery.envelope().system().sequence(),
            3,
            "only what follows the new arming is delivered"
        );
        Ok(())
    }
}
