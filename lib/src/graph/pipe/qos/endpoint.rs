// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The bound endpoints of a QoS channel: senders, receivers, acknowledgements and the pipe.

use super::*;

pub(super) struct Endpoint {
    pub(super) channel: Arc<QosChannel>,
    pub(super) subscriber: String,
    pub(super) binding: Arc<Binding>,
}
impl Endpoint {
    pub(super) fn delivery(self: &Arc<Self>, state: &State, after: u64) -> Option<Delivery> {
        let (position, envelope) = state
            .entries
            .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
            .next()?;
        let delivery = Delivery::new(
            envelope.clone(),
            Some(Box::new(Ack {
                endpoint: self.clone(),
                position: *position,
            })),
        )
        .with_execution_context(state.contexts.get(position).cloned().unwrap_or_default());
        self.binding.pending.store(true, Ordering::Release);
        Some(delivery)
    }

    pub(super) fn check_writable(&self) -> Result<(), PipeError> {
        self.check()?;
        if self.binding.closed.load(Ordering::Acquire) {
            return Err(PipeError::Closed);
        }
        Ok(())
    }

    pub(super) fn check(&self) -> Result<(), PipeError> {
        self.channel.check()?;
        let bindings = self.channel.bindings.lock_checked("QoS bindings")?;
        if self.binding.cancelled.load(Ordering::Acquire)
            || bindings
                .subscribers
                .get(&self.subscriber)
                .is_none_or(|current| current.generation != self.binding.generation)
        {
            return Err(PipeError::Closed);
        }
        Ok(())
    }
    pub(super) async fn complete(&self, position: u64, skip: bool) -> Result<(), PipeError> {
        if self.channel.shared.is_some() {
            return self.channel.complete_shared(self, position, skip).await;
        }
        let mut state = self.channel.state.lock().await;
        self.check()?;
        let mut metadata = state.metadata.clone();
        let cursor = metadata
            .cursors
            .get_mut(&self.subscriber)
            .context("subscribed endpoint")?;
        if cursor.retired
            || position > metadata.head
            || position < cursor.position
            || !skip && cursor.position.checked_add(1) != Some(position)
        {
            return Err(backend("QoS acknowledgement would skip unprocessed work"));
        }
        cursor.position = position;
        let _wake = WakeOnDrop(&self.channel.changed);
        self.channel.persist(&metadata, None).await?;
        state.publish_metadata(metadata);
        self.check()
            .map_err(|error| PipeError::AcknowledgementUnknown {
                source: error.into(),
            })?;
        Ok(())
    }
}

#[async_trait]
impl PipeControl for Endpoint {
    fn observations(&self) -> Option<Arc<crate::observability::QueueObservations>> {
        Some(self.channel.observations.clone())
    }
    fn close(&self) {
        self.binding.closed.store(true, Ordering::Release);
        self.channel.changed.notify_waiters();
    }
    fn cancel(&self) {
        self.binding.cancelled.store(true, Ordering::Release);
        self.channel.changed.notify_waiters();
    }
    async fn is_idle(&self) -> Result<bool, PipeError> {
        let state = self.channel.state.lock().await;
        self.check()?;
        Ok(!self.binding.pending.load(Ordering::Acquire)
            && state.metadata.cursors[&self.subscriber].position == state.metadata.head)
    }
}

pub(super) struct Sender(pub(super) Arc<Endpoint>);
impl Drop for Sender {
    fn drop(&mut self) {
        self.0.close();
    }
}
#[async_trait]
impl EnvelopeSender for Sender {
    async fn send_message(&self, message: EnvelopeMessage) -> Result<EnqueueReceipt, SendFailure> {
        let result = self.0.channel.publish_bound(&message, Some(&self.0)).await;
        result.map_err(|error| SendFailure::new(message, error))
    }
}

pub(super) struct Ack {
    pub(super) endpoint: Arc<Endpoint>,
    pub(super) position: u64,
}
#[async_trait]
impl Acknowledgement for Ack {
    async fn complete(self: Box<Self>, outcome: HandlingOutcome) -> Result<(), PipeError> {
        match outcome {
            HandlingOutcome::Handled => self.endpoint.complete(self.position, false).await,
            HandlingOutcome::Failed { reason } => {
                log::warn!(
                    "QoS delivery {} remains unacknowledged: {reason}",
                    self.position
                );
                Ok(())
            }
        }
    }
}
impl Drop for Ack {
    fn drop(&mut self) {
        self.endpoint
            .binding
            .pending
            .store(false, Ordering::Release);
        self.endpoint.channel.changed.notify_waiters();
    }
}

pub(super) struct Receiver {
    pub(super) endpoint: Arc<Endpoint>,
    pub(super) gap_policy: ReplayGapPolicy,
    pub(super) batch: Option<BatchCollection>,
}

pub(super) struct BatchCollection {
    pub(super) buffer: crate::graph::pipe::batching::BatchBuffer,
    pub(super) lease: Arc<BatchLease>,
}
pub(super) struct BatchLease {
    pub(super) endpoint: Arc<Endpoint>,
    pub(super) interrupted: tokio::sync::Mutex<bool>,
}
impl Drop for BatchLease {
    fn drop(&mut self) {
        self.endpoint
            .binding
            .pending
            .store(false, Ordering::Release);
        self.endpoint.channel.changed.notify_waiters();
    }
}
pub(super) struct BatchAck {
    pub(super) lease: Arc<BatchLease>,
    pub(super) position: u64,
}
#[async_trait]
impl Acknowledgement for BatchAck {
    async fn complete(self: Box<Self>, outcome: HandlingOutcome) -> Result<(), PipeError> {
        let mut interrupted = self.lease.interrupted.lock().await;
        if *interrupted {
            return Err(backend(
                "interrupted QoS batch acknowledgement requires reconstruction",
            ));
        }
        match outcome {
            HandlingOutcome::Handled => {
                *interrupted = true;
                self.lease.endpoint.complete(self.position, false).await?;
                *interrupted = false;
                Ok(())
            }
            HandlingOutcome::Failed { reason } => {
                log::warn!(
                    "QoS batch delivery {} remains unacknowledged: {reason}",
                    self.position
                );
                Ok(())
            }
        }
    }
}

/// A subscriber's cursor on a channel that prunes its oldest records.
pub(super) struct RetainedCursor(pub(super) Arc<Endpoint>);

#[async_trait]
impl crate::graph::RetainedInput for RetainedCursor {
    async fn retained(&self) -> Result<bool, PipeError> {
        let state = self.0.channel.state.lock().await;
        self.0.check()?;
        let position = state.metadata.cursors[&self.0.subscriber].position;
        Ok(state.oldest.is_none_or(|oldest| position >= oldest - 1))
    }

    async fn skip_unretained(&self) -> Result<Option<crate::graph::BootstrapWatermark>, PipeError> {
        let (position, head, envelope) = {
            let state = self.0.channel.state.lock().await;
            self.0.check()?;
            let position = state.metadata.cursors[&self.0.subscriber].position;
            if state.oldest.is_none_or(|oldest| position >= oldest - 1) {
                return Ok(None);
            }
            let head = state.metadata.head;
            let envelope = state
                .entries
                .get(&head)
                .cloned()
                .ok_or_else(|| backend("QoS head record is not retained"))?;
            (position, head, envelope)
        };
        let progress = crate::graph::GraphProducerProgress::from_envelope(&envelope)
            .map_err(PipeError::Backend)?;
        let cut = crate::graph::BootstrapWatermark {
            stream: envelope.system().stream().clone(),
            source_id: None,
            sequence: progress
                .as_ref()
                .map_or(envelope.system().sequence(), |progress| progress.sequence()),
            position: None,
            producer: progress.map(|progress| progress.identity().clone()),
        };
        self.0.complete(head, true).await?;
        log::warn!(
            "QoS subscriber {} lost positions after {position}; a fresh snapshot resumes it after {head}",
            self.0.subscriber,
        );
        Ok(Some(cut))
    }
}

#[async_trait]
impl EnvelopeReceiver for Receiver {
    fn retained_input(&self) -> Option<Arc<dyn crate::graph::RetainedInput>> {
        (self.endpoint.channel.definition.retention == RetentionPolicy::PruneOldest)
            .then(|| Arc::new(RetainedCursor(self.endpoint.clone())) as _)
    }
    fn supports_batch_receive(&self) -> bool {
        true
    }
    fn take_pending_batch(&mut self) -> Result<Vec<Delivery>, PipeError> {
        self.endpoint.check()?;
        Ok(self
            .batch
            .take()
            .map(|batch| batch.buffer.deliveries.into_iter().collect())
            .unwrap_or_default())
    }

    async fn receive_batch(
        &mut self,
        limits: crate::graph::ReactionBatching,
        port: &crate::graph::PortId,
    ) -> Result<Vec<Delivery>, PipeError> {
        limits.validate().map_err(PipeError::Backend)?;
        let endpoint = self.endpoint.clone();
        loop {
            self.endpoint.check()?;
            if self.batch.as_ref().is_some_and(|batch| batch.buffer.full()) {
                return self.take_pending_batch();
            }
            let notified = endpoint.channel.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let mut state = self.endpoint.channel.state.lock().await;
            self.endpoint.check()?;
            let cursor = &state.metadata.cursors[&self.endpoint.subscriber];
            if cursor.retired {
                return Err(backend("QoS subscriber is retired"));
            }
            if self.endpoint.binding.pending.load(Ordering::Acquire) && self.batch.is_none() {
                drop(state);
                self.endpoint.channel.wait_changed(notified).await?;
                continue;
            }
            let after = self
                .batch
                .as_ref()
                .map_or(cursor.position, |batch| batch.buffer.after);
            if let Some(oldest) = state.oldest {
                if after < oldest - 1 {
                    drop(state);
                    if self.batch.is_some() {
                        return self.take_pending_batch();
                    }
                    if self.gap_policy == ReplayGapPolicy::Strict {
                        return Err(PipeError::PositionUnavailable {
                            requested: after,
                            oldest,
                        });
                    }
                    self.endpoint.complete(oldest - 1, true).await?;
                    log::warn!(
                        "QoS subscriber {} explicitly skips positions {}..{}",
                        self.endpoint.subscriber,
                        after + 1,
                        oldest
                    );
                    continue;
                }
            }
            if self.endpoint.channel.shared.is_some()
                && state.page_limits.is_some()
                && after.checked_add(1).is_some_and(|next| {
                    next <= state.metadata.head && !state.entries.contains_key(&next)
                })
            {
                drop(state);
                // Shared page refill owns the storage gate before the journal
                // lock. Do not bypass its established lock ordering to prefetch.
                if self.batch.is_some() {
                    return self.take_pending_batch();
                }
                let delivery = self
                    .endpoint
                    .channel
                    .refill_shared_delivery(&self.endpoint)
                    .await?;
                self.endpoint.check()?;
                if let Some(delivery) = delivery {
                    return Ok(vec![delivery]);
                }
                continue;
            }
            self.endpoint.channel.cache_after(&mut state, after).await?;
            self.endpoint.check()?;
            let candidate = state
                .entries
                .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
                .next()
                .map(|(position, envelope)| (*position, envelope.clone()));
            if let Some((position, envelope)) = candidate {
                let execution_context = state.contexts.get(&position).cloned().unwrap_or_default();
                let bytes = match &self.batch {
                    Some(batch) => batch.buffer.size(&envelope, &execution_context)?,
                    None => {
                        crate::graph::ReactionBatching::input_size(&crate::graph::InputEnvelope {
                            execution_context: execution_context.clone(),
                            port: port.clone(),
                            envelope: envelope.clone(),
                        })
                        .map_err(PipeError::Backend)?
                    }
                };
                if self.batch.is_none() {
                    let buffer =
                        crate::graph::pipe::batching::BatchBuffer::new(limits, port.clone())?;
                    self.endpoint.binding.pending.store(true, Ordering::Release);
                    self.batch = Some(BatchCollection {
                        buffer,
                        lease: Arc::new(BatchLease {
                            endpoint: self.endpoint.clone(),
                            interrupted: tokio::sync::Mutex::new(false),
                        }),
                    });
                }
                let batch = self.batch.as_mut().context("batch lease")?;
                if !batch.buffer.can_push(&envelope, bytes) {
                    drop(state);
                    return self.take_pending_batch();
                }
                let delivery = Delivery::new(
                    envelope,
                    Some(Box::new(BatchAck {
                        lease: batch.lease.clone(),
                        position,
                    })),
                )
                .with_execution_context(execution_context);
                batch.buffer.push(position, delivery, bytes);
                continue;
            }
            if self.endpoint.binding.closed.load(Ordering::Acquire) {
                drop(state);
                return self.take_pending_batch();
            }
            drop(state);
            if let Some(batch) = &self.batch {
                tokio::select! {
                    result = self.endpoint.channel.wait_changed(notified) => result?,
                    _ = tokio::time::sleep_until(batch.buffer.deadline) => return self.take_pending_batch(),
                }
            } else {
                self.endpoint.channel.wait_changed(notified).await?;
            }
        }
    }

    async fn receive(&mut self) -> Result<Option<Delivery>, PipeError> {
        if let Some(batch) = &mut self.batch {
            self.endpoint.check()?;
            batch.buffer.finished = true;
            let delivery = batch.buffer.deliveries.pop_front();
            if batch.buffer.deliveries.is_empty() {
                self.batch = None;
            }
            if delivery.is_some() {
                return Ok(delivery);
            }
        }
        loop {
            let notified = self.endpoint.channel.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let mut state = self.endpoint.channel.state.lock().await;
            self.endpoint.check()?;
            let cursor = &state.metadata.cursors[&self.endpoint.subscriber];
            if cursor.retired {
                return Err(backend("QoS subscriber is retired"));
            }
            if self.endpoint.binding.pending.load(Ordering::Acquire) {
                drop(state);
                self.endpoint.channel.wait_changed(notified).await?;
                continue;
            }
            if let Some(oldest) = state.oldest {
                if cursor.position < oldest - 1 {
                    let requested = cursor.position;
                    drop(state);
                    if self.gap_policy == ReplayGapPolicy::Strict {
                        return Err(PipeError::PositionUnavailable { requested, oldest });
                    }
                    self.endpoint.complete(oldest - 1, true).await?;
                    log::warn!(
                        "QoS subscriber {} explicitly skips positions {}..{}",
                        self.endpoint.subscriber,
                        requested + 1,
                        oldest
                    );
                    continue;
                }
            }
            let after = cursor.position;
            if self.endpoint.channel.shared.is_some()
                && state.page_limits.is_some()
                && after.checked_add(1).is_some_and(|next| {
                    next <= state.metadata.head && !state.entries.contains_key(&next)
                })
            {
                drop(state);
                let delivery = self
                    .endpoint
                    .channel
                    .refill_shared_delivery(&self.endpoint)
                    .await?;
                self.endpoint.check()?;
                if delivery.is_some() {
                    return Ok(delivery);
                }
                continue;
            }
            self.endpoint.channel.cache_after(&mut state, after).await?;
            self.endpoint.check()?;
            if let Some(delivery) = self.endpoint.delivery(&state, after) {
                return Ok(Some(delivery));
            }
            if self.endpoint.binding.closed.load(Ordering::Acquire) {
                return Ok(None);
            }
            drop(state);
            self.endpoint.channel.wait_changed(notified).await?;
        }
    }
}
impl Drop for Receiver {
    fn drop(&mut self) {
        self.endpoint.cancel();
    }
}

pub(super) struct QosPipe {
    pub(super) capabilities: PipeCapabilities,
    pub(super) sender: Arc<Sender>,
    pub(super) receiver: Option<Receiver>,
}
impl Pipe for QosPipe {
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
