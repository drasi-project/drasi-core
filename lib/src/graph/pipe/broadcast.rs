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

use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex, MutexGuard},
};

use async_trait::async_trait;
use tokio::sync::Notify;

use crate::graph::{
    pipe::metrics::PipeMetrics, Delivery, EnqueueReceipt, EnvelopeMessage, EnvelopeReceiver,
    EnvelopeSender, Pipe, PipeCapabilities, PipeCapability, PipeControl, PipeError,
    PipeMetricsSnapshot, PipeProvider, ProvidedPipe, SendFailure,
};

/// What a [`BroadcastPipe`]'s receiver sees after the pipe dropped envelopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BroadcastLagPolicy {
    /// The receiver gets a `Lagged` error: a pipe failure, not a delivery.
    Report,
    /// Explicitly lossy behavior: log/count skipped events and keep receiving.
    SkipWithNotification,
}

/// A [`BroadcastPipe`]: single receiver, `capacity` envelopes, drop-oldest.
#[derive(Debug, Clone, Copy)]
pub struct BroadcastPipeConfig {
    pub capacity: usize,
    pub lag_policy: BroadcastLagPolicy,
}

impl PipeProvider for BroadcastPipeConfig {
    fn specification(&self) -> Option<crate::graph::DesiredPipe> {
        Some(crate::graph::DesiredPipe::Broadcast {
            capacity: self.capacity,
            lag_policy: self.lag_policy,
        })
    }
    fn capabilities(&self) -> Result<PipeCapabilities, PipeError> {
        let capacity = NonZeroUsize::new(self.capacity).ok_or(PipeError::InvalidCapacity)?;
        Ok(PipeCapabilities::try_new(
            [PipeCapability::FifoPerStream],
            Some(capacity),
        )?)
    }
    fn create(&self) -> Result<ProvidedPipe, PipeError> {
        let pipe = BroadcastPipe::new(*self)?;
        let control = pipe.control();
        Ok(ProvidedPipe {
            pipe: Box::new(pipe),
            control,
        })
    }
}

struct Queue {
    values: VecDeque<EnvelopeMessage>,
    lagged: u64,
    closed: bool,
    cancelled: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    notify: Notify,
    capacity: usize,
    metrics: PipeMetrics,
}

impl Shared {
    fn lock(&self) -> Result<MutexGuard<'_, Queue>, PipeError> {
        self.queue.lock().map_err(|error| {
            PipeError::Backend(anyhow::anyhow!("broadcast queue poisoned: {error}"))
        })
    }
    fn close(&self, cancel: bool) {
        let mut queue = match self.queue.lock() {
            Ok(queue) => queue,
            Err(error) => {
                log::error!("Closing a poisoned broadcast queue: {error}");
                error.into_inner()
            }
        };
        queue.closed = true;
        queue.cancelled |= cancel;
        if queue.cancelled {
            self.metrics.discarded(queue.values.len());
            queue.values.clear();
            queue.lagged = 0;
        }
        drop(queue);
        self.notify.notify_waiters();
    }
}

#[async_trait]
impl PipeControl for Shared {
    async fn is_idle(&self) -> Result<bool, PipeError> {
        let queue = self.lock()?;
        if queue.cancelled {
            return Err(PipeError::Closed);
        }
        Ok(queue.values.is_empty())
    }
    fn close(&self) {
        self.close(false);
    }
    fn cancel(&self) {
        self.close(true);
    }
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        Some(self.metrics.snapshot())
    }
    fn observations(&self) -> Option<Arc<crate::observability::QueueObservations>> {
        Some(self.metrics.observations.clone())
    }
}

struct Sender(Arc<Shared>);

#[async_trait]
impl EnvelopeSender for Sender {
    async fn send_message(&self, message: EnvelopeMessage) -> Result<EnqueueReceipt, SendFailure> {
        let mut queue = match self.0.lock() {
            Ok(queue) => queue,
            Err(error) => return Err(SendFailure::new(message, error)),
        };
        if queue.closed {
            return Err(SendFailure::new(message, PipeError::Closed));
        }
        if queue.values.len() == self.0.capacity {
            queue.values.pop_front();
            queue.lagged = queue.lagged.saturating_add(1);
            self.0.metrics.discarded(1);
        }
        let receipt = EnqueueReceipt::new(message.envelope.id().clone());
        queue.values.push_back(message);
        self.0.metrics.accepted();
        drop(queue);
        self.0.notify.notify_one();
        Ok(receipt)
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.0.close(false);
    }
}

struct Receiver {
    shared: Arc<Shared>,
    policy: BroadcastLagPolicy,
}

#[async_trait]
impl EnvelopeReceiver for Receiver {
    async fn receive(&mut self) -> Result<Option<Delivery>, PipeError> {
        loop {
            let notified = self.shared.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut queue = self.shared.lock()?;
                if queue.lagged > 0 {
                    let skipped = std::mem::take(&mut queue.lagged);
                    if self.policy == BroadcastLagPolicy::Report {
                        return Err(PipeError::Lagged { skipped });
                    }
                    log::warn!("Broadcast computation pipe skipped {skipped} envelopes under explicit lossy policy");
                }
                if let Some(envelope) = queue.values.pop_front() {
                    self.shared.metrics.delivered();
                    return Ok(Some(Delivery::from_message(envelope, None)));
                }
                if queue.closed {
                    return Ok(None);
                }
            }
            notified.await;
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.shared.close(true);
    }
}

/// A bounded, lossy, single-receiver pipe: when full it drops the **oldest**
/// queued envelope to accept the new one, so the sender never waits, and the
/// receiver learns of the loss by its [`BroadcastLagPolicy`].
///
/// Despite the name it is not multicast: like every graph pipe it has exactly
/// one receiver, one per graph edge (graph fanout gives each edge its own
/// pipe, sharing immutable events). "Broadcast" names the delivery style of
/// a live feed that keeps moving, as opposed to QoS multicast
/// ([`crate::graph::QosPipeConfig`]), whose subscribers share one journal. No
/// backpressure, durability, acknowledgement or lossless delivery is
/// advertised.
pub struct BroadcastPipe {
    capabilities: PipeCapabilities,
    sender: Arc<Sender>,
    receiver: Option<Receiver>,
}

impl BroadcastPipe {
    pub fn new(config: BroadcastPipeConfig) -> Result<Self, PipeError> {
        let capabilities = config.capabilities()?;
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                values: VecDeque::new(),
                lagged: 0,
                closed: false,
                cancelled: false,
            }),
            notify: Notify::new(),
            capacity: config.capacity,
            metrics: PipeMetrics::default(),
        });
        Ok(Self {
            capabilities,
            sender: Arc::new(Sender(shared.clone())),
            receiver: Some(Receiver {
                shared,
                policy: config.lag_policy,
            }),
        })
    }
    pub fn control(&self) -> Arc<dyn PipeControl> {
        self.sender.0.clone()
    }
}

impl Pipe for BroadcastPipe {
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        self.control().metrics()
    }
    fn capabilities(&self) -> &PipeCapabilities {
        &self.capabilities
    }
    fn sender(&self) -> Arc<dyn EnvelopeSender> {
        self.sender.clone()
    }
    fn take_receiver(&mut self) -> Result<Box<dyn EnvelopeReceiver>, PipeError> {
        self.receiver
            .take()
            .map(|receiver| Box::new(receiver) as Box<dyn EnvelopeReceiver>)
            .ok_or(PipeError::ReceiverTaken)
    }
}

#[cfg(test)]
mod foundation_tests {
    use super::*;

    #[tokio::test]
    async fn poisoned_queue_fails_send_receive_and_observation_but_can_be_closed() {
        let mut pipe = BroadcastPipe::new(BroadcastPipeConfig {
            capacity: 1,
            lag_policy: BroadcastLagPolicy::Report,
        })
        .expect("pipe");
        let mut receiver = pipe.take_receiver().expect("receiver");
        let shared = pipe.sender.0.clone();
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = shared.queue.lock().expect("lock");
            panic!("injected owner failure");
        }))
        .is_err());
        let original = crate::graph::pipe::test_envelope(1);
        let failure = pipe
            .sender()
            .send(original.clone())
            .await
            .expect_err("poisoned send");
        assert_eq!(
            failure.acceptance(),
            crate::graph::AcceptanceState::NotAccepted
        );
        assert!(Arc::ptr_eq(failure.envelope.event(), original.event()));
        assert!(matches!(failure.error, PipeError::Backend(_)));
        assert!(matches!(
            receiver.receive().await,
            Err(PipeError::Backend(_))
        ));
        assert!(matches!(shared.is_idle().await, Err(PipeError::Backend(_))));
        shared.close(false);
        shared.close(true);
    }
}
