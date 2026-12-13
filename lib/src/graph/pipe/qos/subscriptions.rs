// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Subscriber cursors: subscribing, unsubscribing, retiring and binding endpoints.

use super::*;

impl QosChannel {
    /// Gives `subscriber` a read position from `start` when it has none, and
    /// persists it before returning. An existing position is kept, so a rebind,
    /// restart or reopen never moves it. A retired subscriber starts afresh.
    pub async fn subscribe(
        &self,
        subscriber: &str,
        start: SubscriptionStart,
    ) -> Result<(), PipeError> {
        drasi_contracts::data::validate_identifier("QoS subscriber", subscriber)?;
        let mut state = self.state.lock().await;
        self.check()?;
        let metadata = state.subscribed(subscriber, start)?;
        if let Some(metadata) = metadata {
            if self.shared.is_some() {
                drop(state);
                self.subscribe_shared(subscriber, start).await?;
            } else {
                let _wake = WakeOnDrop(&self.changed);
                self.persist(&metadata, None).await?;
                state.publish_metadata(metadata);
            }
        }
        self.bindings
            .lock_checked("QoS bindings")?
            .positions
            .insert(subscriber.to_owned());
        Ok(())
    }

    /// Moves `subscriber`'s read position back to the oldest record the
    /// channel retains, so a subscriber rebuilt from its inputs reads the
    /// retained history again (7.3). Only before the subscriber reads.
    pub(crate) async fn rewind(&self, subscriber: &str) -> Result<(), PipeError> {
        if self.shared.is_some() {
            return Err(backend("a shared QoS journal cannot rewind one subscriber"));
        }
        let mut state = self.state.lock().await;
        self.check()?;
        let floor = state
            .oldest
            .map_or(state.metadata.head, |oldest| oldest - 1);
        let mut metadata = state.metadata.clone();
        let cursor = metadata
            .cursors
            .get_mut(subscriber)
            .filter(|cursor| !cursor.retired)
            .ok_or_else(|| backend("unknown QoS subscriber"))?;
        if cursor.position <= floor {
            return Ok(());
        }
        cursor.position = floor;
        let _wake = WakeOnDrop(&self.changed);
        self.persist(&metadata, None).await?;
        state.publish_metadata(metadata);
        Ok(())
    }

    /// Retires `subscriber` if it has an unretired read position. The graph
    /// calls it after cancelling a removed edge (unless its subscriber was
    /// removed with its data preserved), which releases the history held for
    /// it. Subscribing the same edge again later is a fresh start.
    pub(crate) async fn unsubscribe(&self, subscriber: &str) -> Result<(), PipeError> {
        {
            let state = self.state.lock().await;
            self.check()?;
            if state
                .metadata
                .cursors
                .get(subscriber)
                .is_none_or(|cursor| cursor.retired)
            {
                return Ok(());
            }
            // The same edge was subscribed and bound again meanwhile.
            if self
                .bindings
                .lock_checked("QoS bindings")?
                .subscribers
                .get(subscriber)
                .is_some_and(|binding| !binding.cancelled.load(Ordering::Acquire))
            {
                return Ok(());
            }
        }
        self.retire(subscriber).await
    }

    /// Abandon a disconnected subscriber's remaining obligation explicitly.
    /// Subscribing the same identity again later starts from its new edge's
    /// start, never from the retired position.
    pub async fn retire(&self, subscriber: &str) -> Result<(), PipeError> {
        if self.shared.is_some() {
            self.retire_shared(subscriber).await?;
        } else {
            let mut state = self.state.lock().await;
            self.check()?;
            {
                let bindings = self.bindings.lock_checked("QoS bindings")?;
                if bindings
                    .subscribers
                    .get(subscriber)
                    .is_some_and(|binding| !binding.cancelled.load(Ordering::Acquire))
                {
                    return Err(backend("disconnect a QoS subscriber before retiring it"));
                }
            }
            let mut metadata = state.metadata.clone();
            let cursor = metadata
                .cursors
                .get_mut(subscriber)
                .ok_or_else(|| backend("unknown QoS subscriber"))?;
            cursor.retired = true;
            let _wake = WakeOnDrop(&self.changed);
            self.persist(&metadata, None).await?;
            state.publish_metadata(metadata);
        }
        self.bindings
            .lock_checked("QoS bindings")?
            .positions
            .remove(subscriber);
        Ok(())
    }

    pub(super) fn bind(
        self: &Arc<Self>,
        subscriber: &str,
        gap_policy: ReplayGapPolicy,
    ) -> Result<ProvidedPipe, PipeError> {
        self.check()?;
        let mut bindings = self.bindings.lock_checked("QoS bindings")?;
        if !bindings.positions.contains(subscriber) {
            return Err(backend(
                "QoS subscriber has no read position; subscribe its edge before binding",
            ));
        }
        if self.configuring_replay.load(Ordering::Acquire) {
            return Err(backend("output replay configuration is still committing"));
        }
        if bindings
            .subscribers
            .get(subscriber)
            .is_some_and(|binding| !binding.cancelled.load(Ordering::Acquire))
        {
            return Err(backend("QoS subscriber already has a live owner"));
        }
        if let Some(shared) = &self.shared {
            if shared.subscriber_write_pending(subscriber)? {
                return Err(backend(
                    "QoS subscriber has an unfinished progress operation",
                ));
            }
        }
        bindings.generation = bindings
            .generation
            .checked_add(1)
            .ok_or_else(|| backend("QoS binding generation exhausted"))?;
        let binding = Arc::new(Binding {
            generation: bindings.generation,
            closed: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            pending: AtomicBool::new(false),
        });
        bindings
            .subscribers
            .insert(subscriber.to_owned(), binding.clone());
        let endpoint = Arc::new(Endpoint {
            channel: self.clone(),
            subscriber: subscriber.to_owned(),
            binding,
        });
        Ok(ProvidedPipe {
            control: endpoint.clone(),
            pipe: Box::new(QosPipe {
                capabilities: self.definition.capabilities()?,
                sender: Arc::new(Sender(endpoint.clone())),
                receiver: Some(Receiver {
                    endpoint,
                    gap_policy,
                    batch: None,
                }),
            }),
        })
    }
}
