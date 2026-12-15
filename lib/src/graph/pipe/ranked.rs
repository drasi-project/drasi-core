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

use crate::graph::*;
use anyhow::Context as _;
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use std::result::Result;
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::Notify;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RankedInputPipeConfig {
    pub queue: ResourceId,
    pub capacity: usize,
    pub source_rank: usize,
    /// Some identifies a SourceEvent stream; None explicitly uses producer sequence.
    pub source_id: Option<crate::graph::ComponentId>,
    pub drop_when_full: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Closure {
    Open,
    Draining,
    Cancelled,
}

struct Binding {
    rank: usize,
    generation: u64,
    metrics: crate::graph::pipe::metrics::PipeMetrics,
}

#[derive(Clone)]
struct Entry {
    key: (Option<chrono::DateTime<chrono::Utc>>, usize, u64),
    generation: u64,
    envelope: ChangeEnvelope,
    execution_context: ExecutionContext,
}

impl crate::graph::pipe::ordered_heap::QueueOrder for Entry {
    fn priority_time(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.key.0
    }
    fn priority_rank(&self) -> Option<(usize, u64)> {
        Some((self.key.1, self.key.2))
    }
}

#[derive(Default)]
struct State {
    heap: crate::graph::pipe::ordered_heap::OrderedHeap<Entry>,
    bindings: BTreeMap<usize, (Arc<Binding>, Closure)>,
    next_generation: u64,
    next_admission: u64,
    closed: bool,
}

/// One finite priority inbox shared by all inputs to one query.
///
/// Each producer's earliest admitted sequence is its head. Compare those heads
/// by timestamp/rank; a backwards clock cannot jump a recovery watermark past
/// unprocessed work. Untimed native heads delimit groups by admission order;
/// their envelopes retain the absent timestamp. No idle source is awaited.
pub struct RankedInputQueue {
    observations: Arc<crate::observability::QueueObservations>,
    capacity: usize,
    state: Mutex<State>,
    changed: Notify,
}

impl RankedInputQueue {
    pub fn new(capacity: usize) -> anyhow::Result<Arc<Self>> {
        anyhow::ensure!(capacity > 0, "ranked input capacity must be nonzero");
        Ok(Arc::new(Self {
            observations: Arc::default(),
            capacity,
            state: Mutex::new(State::default()),
            changed: Notify::new(),
        }))
    }

    pub fn resource(self: &Arc<Self>) -> ResourceHandle {
        ResourceHandle::new(ResourcePurpose::Pipe, self.clone()).with_cleanup(self.clone())
    }

    fn bind(self: &Arc<Self>, config: &RankedInputPipeConfig) -> Result<RankedPipe, PipeError> {
        let mut state = self.state.lock_checked(OWNERSHIP)?;
        if state.closed {
            return Err(PipeError::Closed);
        }
        if self.capacity != config.capacity || state.bindings.contains_key(&config.source_rank) {
            return Err(PipeError::Backend(anyhow::anyhow!(
                "ranked input capacity differs or source rank is already bound"
            )));
        }
        let generation = state.next_generation;
        state.next_generation = generation.checked_add(1).ok_or_else(exhausted)?;
        let binding = Arc::new(Binding {
            rank: config.source_rank,
            generation,
            metrics: crate::graph::pipe::metrics::PipeMetrics::default(),
        });
        state
            .bindings
            .insert(binding.rank, (binding.clone(), Closure::Open));
        Ok(RankedPipe {
            capabilities: config.capabilities()?,
            sender: Arc::new(Sender {
                queue: self.clone(),
                binding: binding.clone(),
                config: config.clone(),
            }),
            receiver: Some(Receiver {
                queue: self.clone(),
                binding: binding.clone(),
            }),
            control: Arc::new(Control {
                queue: Arc::downgrade(self),
                binding,
            }),
        })
    }

    fn closure(state: &State, binding: &Binding) -> Closure {
        state
            .bindings
            .get(&binding.rank)
            .filter(|(current, _)| current.generation == binding.generation)
            .map_or(Closure::Cancelled, |(_, closure)| *closure)
    }

    fn close(&self, binding: &Binding, cancel: bool) {
        let mut state = self.state.lock_recover();
        if Self::closure(&state, binding) == Closure::Cancelled {
            return;
        }
        if cancel {
            let before = state.heap.len();
            state.heap.retain(|entry| {
                entry.key.1 != binding.rank || entry.generation != binding.generation
            });
            binding.metrics.discarded(before - state.heap.len());
            self.observations.discarded(before - state.heap.len());
            self.observations.set_depth(state.heap.len());
            state.bindings.remove(&binding.rank);
        } else if let Some((_, closure)) = state.bindings.get_mut(&binding.rank) {
            *closure = Closure::Draining;
        }
        drop(state);
        self.changed.notify_waiters();
    }
}

const OWNERSHIP: &str = "ranked input ownership";
fn exhausted() -> PipeError {
    PipeError::Backend(anyhow::anyhow!(
        "ranked input generation or admission counter exhausted"
    ))
}

#[async_trait]
impl ResourceCleanup for RankedInputQueue {
    async fn shutdown(&self) -> anyhow::Result<()> {
        let mut state = self.state.lock_checked(OWNERSHIP)?;
        state.closed = true;
        self.observations.discarded(state.heap.len());
        self.observations.set_depth(0);
        for entry in std::mem::take(&mut state.heap).drain() {
            if let Some((binding, _)) = state.bindings.get(&entry.key.1) {
                binding.metrics.discarded(1);
            }
        }
        state.bindings.clear();
        drop(state);
        self.changed.notify_waiters();
        Ok(())
    }
}

impl PipeProvider for RankedInputPipeConfig {
    fn specification(&self) -> Option<DesiredPipe> {
        Some(DesiredPipe::Ranked(self.clone()))
    }
    fn resource_dependencies(&self) -> BTreeMap<ResourceId, ResourcePurpose> {
        BTreeMap::from([(self.queue.clone(), ResourcePurpose::Pipe)])
    }
    fn validate_resources(
        &self,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<(), PipeError> {
        if let Some(resource) = resources.get(&self.queue) {
            let queue = resource
                .get::<RankedInputQueue>()
                .map_err(|error| PipeError::Backend(error.into()))?;
            if queue.capacity != self.capacity {
                return Err(PipeError::InvalidCapacity);
            }
        }
        Ok(())
    }
    fn capabilities(&self) -> Result<PipeCapabilities, PipeError> {
        let capacity = NonZeroUsize::new(self.capacity).ok_or(PipeError::InvalidCapacity)?;
        // Ranked ordering is not producer FIFO. Broadcast inputs explicitly
        // permit drop-newest; channel inputs retain blocking backpressure.
        Ok(PipeCapabilities::try_new(
            [PipeCapability::RankedEventOrder]
                .into_iter()
                .chain((!self.drop_when_full).then_some(PipeCapability::Backpressure)),
            Some(capacity),
        )?)
    }
    fn create(&self) -> Result<ProvidedPipe, PipeError> {
        Err(PipeError::Backend(anyhow::anyhow!(
            "ranked input requires its shared queue binding"
        )))
    }
    fn create_with_resources(
        &self,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ProvidedPipe, PipeError> {
        let queue = resources
            .get(&self.queue)
            .ok_or_else(|| PipeError::Backend(anyhow::anyhow!("ranked input queue is unbound")))?
            .get::<RankedInputQueue>()
            .map_err(|error| PipeError::Backend(error.into()))?;
        let pipe = queue.bind(self)?;
        let control = pipe.control.clone();
        Ok(ProvidedPipe {
            pipe: Box::new(pipe),
            control,
        })
    }
}

struct Control {
    queue: Weak<RankedInputQueue>,
    binding: Arc<Binding>,
}
#[async_trait]
impl PipeControl for Control {
    fn close(&self) {
        if let Some(queue) = self.queue.upgrade() {
            queue.close(&self.binding, false);
        }
    }
    fn cancel(&self) {
        if let Some(queue) = self.queue.upgrade() {
            queue.close(&self.binding, true);
        }
    }
    async fn is_idle(&self) -> Result<bool, PipeError> {
        let queue = self.queue.upgrade().ok_or(PipeError::Closed)?;
        let state = queue.state.lock_checked(OWNERSHIP)?;
        if RankedInputQueue::closure(&state, &self.binding) == Closure::Cancelled {
            return Err(PipeError::Closed);
        }
        let idle = !state.heap.iter().any(|entry| {
            entry.key.1 == self.binding.rank && entry.generation == self.binding.generation
        });
        Ok(idle)
    }
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        Some(self.binding.metrics.snapshot())
    }
    fn observations(&self) -> Option<Arc<crate::observability::QueueObservations>> {
        self.queue.upgrade().map(|queue| queue.observations.clone())
    }
}

struct Sender {
    queue: Arc<RankedInputQueue>,
    binding: Arc<Binding>,
    config: RankedInputPipeConfig,
}
impl Drop for Sender {
    fn drop(&mut self) {
        self.queue.close(&self.binding, false);
    }
}

#[async_trait]
impl EnvelopeSender for Sender {
    async fn send_message(&self, message: EnvelopeMessage) -> Result<EnqueueReceipt, SendFailure> {
        let EnvelopeMessage {
            envelope,
            execution_context,
        } = message;
        let key = match &self.config.source_id {
            Some(source) => GraphChangeCodec::source_metadata(&envelope)
                .map_err(anyhow::Error::from)
                .and_then(|metadata| {
                    let metadata = metadata.ok_or_else(|| {
                        anyhow::anyhow!("ranked SourceEvent input omitted source metadata")
                    })?;
                    anyhow::ensure!(
                        &metadata.source_id == source,
                        "ranked input source identity changed"
                    );
                    let sequence = metadata.sequence.ok_or_else(|| {
                        anyhow::anyhow!(
                            "source '{source}' omitted its authoritative event sequence"
                        )
                    })?;
                    Ok((Some(metadata.timestamp), self.binding.rank, sequence))
                }),
            None => Ok((
                envelope.system().timestamp(),
                self.binding.rank,
                envelope.system().sequence(),
            )),
        };
        let key = match key {
            Ok(key) => key,
            Err(error) => {
                return Err(SendFailure {
                    envelope,
                    execution_context,
                    error: PipeError::Backend(error),
                })
            }
        };
        let mut blocked = false;
        loop {
            let changed = self.queue.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = match self.queue.state.lock_checked(OWNERSHIP) {
                    Ok(state) => state,
                    Err(poisoned) => {
                        return Err(SendFailure {
                            envelope,
                            execution_context,
                            error: poisoned.into(),
                        })
                    }
                };
                if state.closed || RankedInputQueue::closure(&state, &self.binding) != Closure::Open
                {
                    return Err(SendFailure {
                        envelope,
                        execution_context,
                        error: PipeError::Closed,
                    });
                }
                if state.heap.len() < self.queue.capacity {
                    let admission = state.next_admission;
                    let Some(next) = admission.checked_add(1) else {
                        return Err(SendFailure {
                            envelope,
                            execution_context,
                            error: exhausted(),
                        });
                    };
                    state.next_admission = next;
                    let receipt = EnqueueReceipt::new(envelope.id().clone());
                    self.binding.metrics.accepted();
                    state.heap.push(
                        Arc::new(Entry {
                            key,
                            generation: self.binding.generation,
                            envelope,
                            execution_context,
                        }),
                        admission,
                    );
                    self.queue.observations.set_depth(state.heap.len());
                    drop(state);
                    self.queue.changed.notify_waiters();
                    return Ok(receipt);
                }
                if self.config.drop_when_full {
                    // Acceptance by a declared lossy input is not delivery.
                    self.binding.metrics.accepted();
                    self.binding.metrics.discarded(1);
                    self.queue.observations.discarded(1);
                    return Ok(EnqueueReceipt::new(envelope.id().clone()));
                }
                if !blocked {
                    self.binding.metrics.blocked();
                    self.queue.observations.blocked();
                    blocked = true;
                }
            }
            changed.await;
        }
    }
}

struct Receiver {
    queue: Arc<RankedInputQueue>,
    binding: Arc<Binding>,
}
impl Drop for Receiver {
    fn drop(&mut self) {
        self.queue.close(&self.binding, true);
    }
}
#[async_trait]
impl EnvelopeReceiver for Receiver {
    async fn receive(&mut self) -> Result<Option<Delivery>, PipeError> {
        loop {
            let changed = self.queue.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.queue.state.lock_checked(OWNERSHIP)?;
                let closure = RankedInputQueue::closure(&state, &self.binding);
                if state.closed || closure == Closure::Cancelled {
                    return Ok(None);
                }
                if state.heap.peek().is_some_and(|entry| {
                    entry.key.1 == self.binding.rank && entry.generation == self.binding.generation
                }) {
                    let entry = state.heap.pop().context("ranked head")?;
                    self.binding.metrics.delivered();
                    self.queue.observations.set_depth(state.heap.len());
                    drop(state);
                    self.queue.changed.notify_waiters();
                    return Ok(Some(
                        Delivery::new(entry.envelope.clone(), None)
                            .with_execution_context(entry.execution_context.clone()),
                    ));
                }
                if closure == Closure::Draining
                    && !state.heap.iter().any(|entry| {
                        entry.key.1 == self.binding.rank
                            && entry.generation == self.binding.generation
                    })
                {
                    return Ok(None);
                }
            }
            changed.await;
        }
    }
}

struct RankedPipe {
    capabilities: PipeCapabilities,
    sender: Arc<Sender>,
    receiver: Option<Receiver>,
    control: Arc<Control>,
}
impl Pipe for RankedPipe {
    fn metrics(&self) -> Option<PipeMetricsSnapshot> {
        self.control.metrics()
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
mod tests;
