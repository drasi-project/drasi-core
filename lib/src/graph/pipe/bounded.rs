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
    future::Future,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};

use crate::graph::{pipe::metrics::PipeMetrics, PipeMetricsSnapshot};
use crate::graph::{
    ChangeEnvelope, Delivery, EnqueueReceipt, EnvelopeMessage, EnvelopeReceiver, EnvelopeSender,
    Pipe, PipeCapabilities, PipeError, SendFailure,
};

/// Out-of-band pipe lifecycle. Implementations must wake pending operations.
/// Close rejects new sends and drains accepted events; cancel may discard them.
/// This handle must not retain a sender or keep a drained receiver alive.
#[async_trait]
pub trait PipeControl: Send + Sync {
    fn close(&self);
    fn cancel(&self);
    /// Authoritative absence of buffered/replayable or provider-in-flight
    /// deliveries, after the graph has parked this pipe's producer. The graph
    /// separately waits for its received deliveries to finish handling.
    async fn is_idle(&self) -> Result<bool, PipeError> {
        Err(PipeError::Backend(anyhow::anyhow!(
            "provider cannot prove a drain boundary"
        )))
    }
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        None
    }
    fn observations(&self) -> Option<Arc<crate::observability::QueueObservations>> {
        None
    }
}

/// A fresh pipe and its sender-independent lifecycle handle.
pub struct ProvidedPipe {
    pub pipe: Box<dyn Pipe>,
    pub control: Arc<dyn PipeControl>,
}

pub(crate) fn observed_control(
    control: Arc<dyn PipeControl>,
    binding: Option<Arc<crate::observability::QueueBinding>>,
    edge_info: metrics::Gauge,
) -> Arc<dyn PipeControl> {
    struct ObservedControl {
        control: Arc<dyn PipeControl>,
        _binding: Arc<crate::observability::QueueBinding>,
        edge_info: metrics::Gauge,
    }
    // The edge stays bound to its queue for exactly as long as this control lives.
    impl Drop for ObservedControl {
        fn drop(&mut self) {
            self.edge_info.set(0.0);
        }
    }
    #[async_trait]
    impl PipeControl for ObservedControl {
        fn close(&self) {
            self.control.close();
        }
        fn cancel(&self) {
            self.control.cancel();
        }
        async fn is_idle(&self) -> Result<bool, PipeError> {
            self.control.is_idle().await
        }
        fn metrics(&self) -> Option<PipeMetricsSnapshot> {
            self.control.metrics()
        }
        fn observations(&self) -> Option<Arc<crate::observability::QueueObservations>> {
            self.control.observations()
        }
    }
    match binding {
        Some(binding) => Arc::new(ObservedControl {
            control,
            _binding: binding,
            edge_info,
        }),
        None => control,
    }
}

/// In-process provider instance, separate from descriptive topology.
///
/// `capabilities` must be side-effect-free. Each `create` must return fresh,
/// exclusively graph-owned endpoints honoring that declaration. External sender
/// clones are not supported by the graph (they can prevent finite completion).
/// The graph requires cancellation-safe receive and synchronous control closure.
pub trait PipeProvider: Send + Sync {
    /// Endpoints sharing this resource receive one producer append. Subscriber
    /// IDs are independent progress owners; all endpoints must share one output.
    fn multicast_subscription(&self) -> Option<(crate::graph::ResourceId, String)> {
        None
    }

    fn specification(&self) -> Option<crate::graph::DesiredPipe> {
        None
    }
    fn resource_dependencies(
        &self,
    ) -> std::collections::BTreeMap<crate::graph::ResourceId, crate::graph::ResourcePurpose> {
        std::collections::BTreeMap::new()
    }
    fn exclusive_resources(&self) -> Vec<crate::graph::ResourceId> {
        Vec::new()
    }
    fn validate_resources(
        &self,
        _resources: &std::collections::BTreeMap<
            crate::graph::ResourceId,
            crate::graph::ResourceHandle,
        >,
    ) -> std::result::Result<(), PipeError> {
        Ok(())
    }
    /// Gives this edge's subscriber its own read position on a multicast
    /// resource before [`Self::create_with_resources`] binds it. The graph
    /// awaits it for every edge it binds; an existing position is kept.
    fn subscribe<'a>(
        &'a self,
        _resources: &'a std::collections::BTreeMap<
            crate::graph::ResourceId,
            crate::graph::ResourceHandle,
        >,
    ) -> futures::future::BoxFuture<'a, std::result::Result<(), PipeError>> {
        Box::pin(async { Ok(()) })
    }
    fn create_with_resources(
        &self,
        _resources: &std::collections::BTreeMap<
            crate::graph::ResourceId,
            crate::graph::ResourceHandle,
        >,
    ) -> std::result::Result<ProvidedPipe, PipeError> {
        self.create()
    }

    fn capabilities(&self) -> std::result::Result<PipeCapabilities, PipeError>;
    fn create(&self) -> std::result::Result<ProvidedPipe, PipeError>;
}

impl PipeProvider for Arc<dyn PipeProvider> {
    fn multicast_subscription(&self) -> Option<(crate::graph::ResourceId, String)> {
        self.as_ref().multicast_subscription()
    }
    fn specification(&self) -> Option<crate::graph::DesiredPipe> {
        self.as_ref().specification()
    }
    fn resource_dependencies(
        &self,
    ) -> std::collections::BTreeMap<crate::graph::ResourceId, crate::graph::ResourcePurpose> {
        self.as_ref().resource_dependencies()
    }
    fn exclusive_resources(&self) -> Vec<crate::graph::ResourceId> {
        self.as_ref().exclusive_resources()
    }
    fn validate_resources(
        &self,
        resources: &std::collections::BTreeMap<
            crate::graph::ResourceId,
            crate::graph::ResourceHandle,
        >,
    ) -> Result<(), PipeError> {
        self.as_ref().validate_resources(resources)
    }
    fn subscribe<'a>(
        &'a self,
        resources: &'a std::collections::BTreeMap<
            crate::graph::ResourceId,
            crate::graph::ResourceHandle,
        >,
    ) -> futures::future::BoxFuture<'a, Result<(), PipeError>> {
        self.as_ref().subscribe(resources)
    }
    fn create_with_resources(
        &self,
        resources: &std::collections::BTreeMap<
            crate::graph::ResourceId,
            crate::graph::ResourceHandle,
        >,
    ) -> Result<ProvidedPipe, PipeError> {
        self.as_ref().create_with_resources(resources)
    }
    fn capabilities(&self) -> Result<PipeCapabilities, PipeError> {
        self.as_ref().capabilities()
    }
    fn create(&self) -> Result<ProvidedPipe, PipeError> {
        self.as_ref().create()
    }
}

/// Configuration/provider for a volatile FIFO queue. Zero is rejected, not repaired.
#[derive(Debug, Clone, Copy)]
pub struct BoundedPipeConfig {
    pub capacity: usize,
}

impl PipeProvider for BoundedPipeConfig {
    fn specification(&self) -> Option<crate::graph::DesiredPipe> {
        Some(crate::graph::DesiredPipe::Bounded {
            capacity: self.capacity,
        })
    }
    fn capabilities(&self) -> std::result::Result<PipeCapabilities, PipeError> {
        if self.capacity > tokio::sync::Semaphore::MAX_PERMITS {
            return Err(PipeError::InvalidCapacity);
        }
        let capacity =
            std::num::NonZeroUsize::new(self.capacity).ok_or(PipeError::InvalidCapacity)?;
        Ok(PipeCapabilities::volatile_bounded(capacity))
    }

    fn create(&self) -> std::result::Result<ProvidedPipe, PipeError> {
        let pipe = BoundedPipe::new(self.capacity)?;
        let control = pipe.control();
        Ok(ProvidedPipe {
            pipe: Box::new(pipe),
            control,
        })
    }
}

/// Volatile FIFO bounded by envelope count and full binary-envelope bytes.
///
/// One envelope larger than `max_bytes` is admitted only when no other byte
/// reservations exist. It reserves the entire budget until received/discarded.
/// Pending sends and downstream handling are not buffered bytes. Separate fan-out
/// pipes each charge the complete envelope, even when its allocations are shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByteBoundedPipeConfig {
    pub capacity: usize,
    pub max_bytes: usize,
}

impl PipeProvider for ByteBoundedPipeConfig {
    fn specification(&self) -> Option<crate::graph::DesiredPipe> {
        Some(crate::graph::DesiredPipe::ByteBounded(*self))
    }

    fn capabilities(&self) -> Result<PipeCapabilities, PipeError> {
        let maximum = Semaphore::MAX_PERMITS.min(u32::MAX as usize);
        if self.max_bytes == 0 || self.max_bytes > maximum {
            return Err(PipeError::Backend(anyhow::anyhow!(
                "pipe byte budget must be in 1..={maximum}, got {}",
                self.max_bytes
            )));
        }
        BoundedPipeConfig {
            capacity: self.capacity,
        }
        .capabilities()
    }

    fn create(&self) -> Result<ProvidedPipe, PipeError> {
        let capabilities = self.capabilities()?;
        let pipe = Queue::<ByteEnvelope>::new(
            capabilities,
            self.capacity,
            ByteBudget {
                maximum: self.max_bytes,
                permits: Arc::new(Semaphore::new(self.max_bytes)),
            },
        );
        let control = pipe.sender.control.clone();
        Ok(ProvidedPipe {
            pipe: Box::new(pipe),
            control,
        })
    }
}

trait QueuedEnvelope: Send + Sync + 'static {
    type Budget: Send + Sync;
    type Reservation: Send;

    fn reserve(
        envelope: &ChangeEnvelope,
        budget: &Self::Budget,
        metrics: &PipeMetrics,
        counted_wait: bool,
    ) -> impl Future<Output = Result<Self::Reservation, PipeError>> + Send;
    fn queued(message: EnvelopeMessage, reservation: Self::Reservation) -> Self;
    fn into_message(self) -> EnvelopeMessage;
}

impl QueuedEnvelope for EnvelopeMessage {
    type Budget = ();
    type Reservation = ();

    fn reserve(
        _: &ChangeEnvelope,
        _: &(),
        _: &PipeMetrics,
        _: bool,
    ) -> impl Future<Output = Result<(), PipeError>> + Send {
        std::future::ready(Ok(()))
    }
    fn queued(message: EnvelopeMessage, _: ()) -> Self {
        message
    }
    fn into_message(self) -> EnvelopeMessage {
        self
    }
}

struct ByteBudget {
    maximum: usize,
    permits: Arc<Semaphore>,
}

struct ByteEnvelope {
    message: EnvelopeMessage,
    reservation: OwnedSemaphorePermit,
}

impl QueuedEnvelope for ByteEnvelope {
    type Budget = ByteBudget;
    type Reservation = OwnedSemaphorePermit;

    async fn reserve(
        envelope: &ChangeEnvelope,
        budget: &ByteBudget,
        metrics: &PipeMetrics,
        counted_wait: bool,
    ) -> Result<Self::Reservation, PipeError> {
        let size = crate::graph::BinaryEnvelopeCodec::encoded_size(envelope)
            .map_err(|error| PipeError::Backend(error.into()))?;
        // An oversized envelope occupies the whole budget, so it cannot share
        // the queue with a normal or another oversized envelope.
        let charge = size.min(budget.maximum);
        if !counted_wait && budget.permits.available_permits() < charge {
            metrics.blocked();
        }
        budget
            .permits
            .clone()
            .acquire_many_owned(charge as u32)
            .await
            .map_err(|_| PipeError::Closed)
    }
    fn queued(message: EnvelopeMessage, reservation: Self::Reservation) -> Self {
        Self {
            message,
            reservation,
        }
    }
    fn into_message(self) -> EnvelopeMessage {
        drop(self.reservation);
        self.message
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Closure {
    Open,
    Draining,
    Cancelled,
}

struct Control(watch::Sender<Closure>, PipeMetrics, AtomicUsize);

#[async_trait]
impl PipeControl for Control {
    async fn is_idle(&self) -> Result<bool, PipeError> {
        if *self.0.borrow() == Closure::Cancelled {
            return Err(PipeError::Closed);
        }
        Ok(self.2.load(Ordering::Acquire) == 0)
    }
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        Some(self.1.snapshot())
    }
    fn observations(&self) -> Option<Arc<crate::observability::QueueObservations>> {
        Some(self.1.observations.clone())
    }
    fn close(&self) {
        self.0.send_if_modified(|state| {
            if *state == Closure::Open {
                *state = Closure::Draining;
                true
            } else {
                false
            }
        });
    }

    fn cancel(&self) {
        self.0.send_replace(Closure::Cancelled);
    }
}

struct Sender<T: QueuedEnvelope> {
    sender: mpsc::Sender<T>,
    control: Arc<Control>,
    budget: T::Budget,
}

#[async_trait]
impl<T: QueuedEnvelope> EnvelopeSender for Sender<T> {
    async fn send_message(
        &self,
        message: EnvelopeMessage,
    ) -> std::result::Result<EnqueueReceipt, SendFailure> {
        let mut closure = self.control.0.subscribe();
        let counted_wait = self.sender.capacity() == 0 && *self.control.0.borrow() == Closure::Open;
        if counted_wait {
            self.control.1.blocked();
        }
        let permit = tokio::select! {
            biased;
            _ = closure.wait_for(|state| *state != Closure::Open) => Err(PipeError::Closed),
            permit = async {
                let reservation = T::reserve(&message.envelope, &self.budget, &self.control.1, counted_wait).await?;
                // A count reservation must never survive an await: it would keep
                // a closed receiver from finishing its drain.
                let permit = self.sender.reserve().await.map_err(|_| PipeError::Closed)?;
                Ok((permit, reservation))
            } => permit,
        };
        // Holding the watch read guard makes enqueue and explicit close linearizable.
        // No await occurs after removing capacity or before returning acceptance.
        let state = self.control.0.borrow();
        match permit {
            Ok((permit, reservation)) if *state == Closure::Open => {
                let receipt = EnqueueReceipt::new(message.envelope.id().clone());
                self.control.1.accepted();
                self.control.2.fetch_add(1, Ordering::AcqRel);
                permit.send(T::queued(message, reservation));
                Ok(receipt)
            }
            result => Err(SendFailure::new(
                message,
                result.err().unwrap_or(PipeError::Closed),
            )),
        }
    }
}

struct Receiver<T: QueuedEnvelope> {
    receiver: mpsc::Receiver<T>,
    control: Arc<Control>,
}

#[async_trait]
impl<T: QueuedEnvelope> EnvelopeReceiver for Receiver<T> {
    async fn receive(&mut self) -> std::result::Result<Option<Delivery>, PipeError> {
        let mut closure = self.control.0.subscribe();
        loop {
            let state = *closure.borrow_and_update();
            match state {
                Closure::Open => {}
                Closure::Draining => self.receiver.close(),
                Closure::Cancelled => {
                    self.receiver.close();
                    // Cancellation is the documented immediate-loss boundary.
                    let mut discarded = 0;
                    while self.receiver.try_recv().is_ok() {
                        discarded += 1;
                    }
                    self.control.1.discarded(discarded);
                    self.control.2.fetch_sub(discarded, Ordering::AcqRel);
                    return Ok(None);
                }
            }
            tokio::select! {
                biased;
                _ = closure.changed() => continue,
                envelope = self.receiver.recv() => {
                    return Ok(envelope.map(|envelope| {
                        self.control.1.delivered();
                        self.control.2.fetch_sub(1, Ordering::AcqRel);
                        Delivery::from_message(envelope.into_message(), None)
                    }));
                }
            }
        }
    }
}

impl<T: QueuedEnvelope> Drop for Receiver<T> {
    fn drop(&mut self) {
        self.control.cancel();
        self.control.1.discarded(self.receiver.len());
        self.control
            .2
            .fetch_sub(self.receiver.len(), Ordering::AcqRel);
    }
}

/// Bounded in-process pipe, advertising only FIFO-per-stream and backpressure.
///
/// A producer must serialize sends in sequence order; timestamps are ignored.
/// Waiting for capacity does not reserve an event or enqueue a hidden copy.
/// Dropping a pending send before acceptance leaves the queue unchanged (the
/// dropped future owns its argument). Explicit close/receiver drop wakes pending
/// sends with `Closed` and the original unaccepted envelope. Receiving is
/// cancellation-safe: removal and returning a delivery occur in the same poll.
///
/// `control().close()` rejects new sends and drains buffered events; `cancel()`
/// discards buffered events when the receiver is next polled/dropped. Neither
/// reverses already delivered processing or external effects. The pipe itself
/// owns a sender: drop it after transferring endpoints for natural end-of-stream.
pub struct BoundedPipe(Queue<EnvelopeMessage>);

struct Queue<T: QueuedEnvelope> {
    capabilities: PipeCapabilities,
    sender: Arc<Sender<T>>,
    receiver: Option<Receiver<T>>,
}

impl BoundedPipe {
    pub fn new(capacity: usize) -> std::result::Result<Self, PipeError> {
        let capabilities = BoundedPipeConfig { capacity }.capabilities()?;
        Ok(Self(Queue::new(capabilities, capacity, ())))
    }

    pub fn control(&self) -> Arc<dyn PipeControl> {
        self.0.sender.control.clone()
    }
}

impl<T: QueuedEnvelope> Queue<T> {
    fn new(capabilities: PipeCapabilities, capacity: usize, budget: T::Budget) -> Self {
        let (sender, receiver) = mpsc::channel(capacity);
        let (closure, _) = watch::channel(Closure::Open);
        let control = Arc::new(Control(
            closure,
            PipeMetrics::default(),
            AtomicUsize::new(0),
        ));
        Self {
            capabilities,
            sender: Arc::new(Sender {
                sender,
                control: control.clone(),
                budget,
            }),
            receiver: Some(Receiver { receiver, control }),
        }
    }
}

impl Pipe for BoundedPipe {
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        self.0.metrics()
    }
    fn capabilities(&self) -> &PipeCapabilities {
        self.0.capabilities()
    }

    fn sender(&self) -> Arc<dyn EnvelopeSender> {
        self.0.sender()
    }

    fn take_receiver(&mut self) -> std::result::Result<Box<dyn EnvelopeReceiver>, PipeError> {
        self.0.take_receiver()
    }
}

impl<T: QueuedEnvelope> Pipe for Queue<T> {
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        self.sender.control.metrics()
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
