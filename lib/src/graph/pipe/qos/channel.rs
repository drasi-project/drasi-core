// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Channel state access: progress, caches, persistence, cleanup and erasure.

use super::*;

impl QosChannel {
    /// A resource handle binding this channel, declaring whether its
    /// accepted envelopes (and the producer identity of a source it admits)
    /// survive a process restart.
    pub fn resource(self: &Arc<Self>) -> ResourceHandle {
        ResourceHandle::new(ResourceRole::StateStore, self.clone())
            .with_cleanup(self.clone())
            .with_claims(drasi_contracts::storage_claims(self.durability))
    }

    pub fn durability(&self) -> drasi_core::interface::StorageDurability {
        self.durability
    }

    pub fn definition(&self) -> &QosChannelDefinition {
        &self.definition
    }

    pub fn max_bytes(&self) -> Option<NonZeroUsize> {
        self.max_bytes
    }

    pub(in crate::graph) fn matches_definition(&self, pipe: &QosPipeConfig) -> bool {
        self.definition == pipe.definition
    }

    pub(super) fn storage(&self) -> Result<Option<Arc<Persistent>>, PipeError> {
        Ok(self.persistent.lock_checked("QoS storage")?.clone())
    }

    pub(super) fn check(&self) -> Result<(), PipeError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(PipeError::Closed);
        }
        if self
            .storage()?
            .as_ref()
            .is_some_and(|store| store.transaction.recovery_required())
        {
            return Err(backend(
                "QoS journal requires shutdown and reconstruction after an interrupted transaction",
            ));
        }
        Ok(())
    }

    pub async fn progress(&self) -> Result<QosChannelProgress, PipeError> {
        let state = self.state.lock().await;
        self.check()?;
        Ok(QosChannelProgress {
            accepted: state.metadata.head,
            earliest_available: state.oldest,
            processed: state
                .metadata
                .cursors
                .iter()
                .map(|(id, cursor)| (id.clone(), cursor.position))
                .collect(),
            retired: state
                .metadata
                .cursors
                .iter()
                .filter(|(_, cursor)| cursor.retired)
                .map(|(id, _)| id.clone())
                .collect(),
            producer_sequence: state.metadata.producer_sequence,
            source_position: state.source_position.clone(),
        })
    }

    pub(super) async fn cache_after(&self, state: &mut State, after: u64) -> Result<(), PipeError> {
        let Some(limits) = state.page_limits else {
            return Ok(());
        };
        let Some(start) = after
            .checked_add(1)
            .filter(|start| *start <= state.metadata.head)
        else {
            return Ok(());
        };
        if state.entries.contains_key(&start) {
            return Ok(());
        }
        let store = self.storage()?.ok_or(PipeError::Closed)?;
        let records = store
            .read_records(after, Some(limits))
            .await
            .map_err(|error| PipeError::Backend(error.into()))?;
        self.check()?;
        let mut entries = BTreeMap::new();
        let mut expected = Some(start);
        let mut replay_scan = replay::ReplayScan::default();
        for (position, bytes) in records {
            if Some(position) != expected || position > state.metadata.head {
                return Err(backend("QoS page positions are inconsistent"));
            }
            let envelope = store
                .codec
                .decode(&bytes)
                .map_err(|error| PipeError::Backend(error.into()))?;
            if envelope.system().stream() != &self.definition.stream {
                return Err(backend("QoS page contains another producer stream"));
            }
            if let Some(admission) = &state.metadata.admission {
                admission.validate_entry(position, &envelope)?;
            }
            if let Some(replay) = &state.metadata.replay {
                replay.validate_entry(
                    state.metadata.head,
                    position,
                    &envelope,
                    &store.codec,
                    &mut replay_scan,
                )?;
            }
            entries.insert(position, envelope);
            expected = position.checked_add(1);
        }
        if entries.is_empty() {
            return Err(backend("QoS page ended before journal head"));
        }
        state.entries = entries;
        Ok(())
    }

    pub(super) async fn refill_shared_delivery(
        &self,
        endpoint: &Arc<Endpoint>,
    ) -> Result<Option<Delivery>, PipeError> {
        let store = self.storage()?.ok_or(PipeError::Closed)?;
        store
            .transaction
            .run(async {
                // Writers take the group gate before channel state. Never invert it.
                let mut state = self.state.lock().await;
                endpoint
                    .check()
                    .map_err(drasi_core::interface::IndexError::other)?;
                let cursor = &state.metadata.cursors[&endpoint.subscriber];
                if cursor.retired {
                    return Err(drasi_core::interface::IndexError::other(backend(
                        "QoS subscriber is retired",
                    ))
                    .into());
                }
                let after = cursor.position;
                if !endpoint.binding.pending.load(Ordering::Acquire)
                    && state.oldest.is_none_or(|oldest| after >= oldest - 1)
                {
                    self.cache_after(&mut state, after)
                        .await
                        .map_err(drasi_core::interface::IndexError::other)?;
                    endpoint
                        .check()
                        .map_err(drasi_core::interface::IndexError::other)?;
                    return Ok(endpoint.delivery(&state, after));
                }
                Ok(None)
            })
            .await
            .map_err(|error| PipeError::Backend(error.into()))
    }

    /// The highest incarnation of output `stream` this channel recorded, on
    /// an entry it journaled or in that entry's history (an output behind a
    /// relay); 0 when it recorded none.
    pub(in crate::graph) async fn recorded_incarnation(
        &self,
        stream: &StreamId,
    ) -> Result<u64, PipeError> {
        let state = self.state.lock().await;
        self.check()?;
        let recorded = state
            .metadata
            .incarnations
            .get(stream)
            .copied()
            .unwrap_or(0);
        Ok(if stream == &self.definition.stream {
            recorded.max(state.producer_incarnation)
        } else {
            recorded
        })
    }

    pub(super) async fn retained_sequence(
        &self,
        state: &mut State,
        incarnation: u64,
        sequence: u64,
    ) -> Result<Option<u64>, PipeError> {
        let mut after = state.oldest.map_or(0, |oldest| oldest - 1);
        loop {
            self.cache_after(state, after).await?;
            if let Some((position, _)) = state
                .entries
                .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
                .find(|(_, saved)| {
                    saved.system().sequence() == sequence
                        && entry_incarnation(saved).is_ok_and(|saved| saved == incarnation)
                })
            {
                return Ok(Some(*position));
            }
            if state.page_limits.is_none() {
                return Ok(None);
            }
            let Some((last, _)) = state.entries.last_key_value() else {
                return Ok(None);
            };
            if *last >= state.metadata.head {
                return Ok(None);
            }
            after = *last;
        }
    }

    pub(super) async fn persist(
        &self,
        metadata: &Metadata,
        append: Option<(u64, &ChangeEnvelope, u64)>,
    ) -> Result<(), PipeError> {
        self.persist_with_state(metadata, append, &[]).await
    }

    /// Commits metadata, an optional appended record and component state
    /// mutations in one transaction.
    pub(super) async fn persist_with_state(
        &self,
        metadata: &Metadata,
        append: Option<(u64, &ChangeEnvelope, u64)>,
        state: &[crate::graph::StateMutation],
    ) -> Result<(), PipeError> {
        let Some(store) = self.storage()? else {
            return Ok(());
        };
        if store.shared {
            return Err(backend(
                "shared QoS writes must use the group transaction path",
            ));
        }
        let bytes =
            Bytes::from(serde_json::to_vec(metadata).map_err(|error| backend(error.to_string()))?);
        if (metadata.admission.is_some() || metadata.replay.is_some())
            && bytes.len() > admission::MAX_METADATA_BYTES
        {
            return Err(backend("receipt metadata exceeds its 4 MiB bound"));
        }
        let record = append
            .map(|(position, envelope, floor)| {
                store
                    .codec
                    .encode(envelope)
                    .map(|bytes| (position, bytes, floor))
            })
            .transpose()
            .map_err(|error| backend(error.to_string()))?;
        let result = store
            .transaction
            .run(async {
                // A refused state commit stages nothing, so it is checked first.
                if let Err(error) = crate::graph::component::state::stage_state(
                    store
                        .transaction
                        .resources()
                        .indexes()
                        .element_index
                        .as_ref(),
                    state,
                )
                .await?
                {
                    return Ok(Err(error));
                }
                if let Some((position, bytes, floor)) = &record {
                    // INVARIANT: the durable pipe checked at open that its transaction has the resources
                    // it uses.
                    #[allow(clippy::expect_used)]
                    store
                        .transaction
                        .resources()
                        .outbox_writer()
                        .expect("validated transaction")
                        .append_and_trim(&store.key, *position, bytes, *floor)
                        .await?;
                }
                // INVARIANT: the durable pipe checked at open that its transaction has the resources
                // it uses.
                #[allow(clippy::expect_used)]
                store
                    .transaction
                    .resources()
                    .checkpoint_store()
                    .expect("validated transaction")
                    .stage_checkpoint(&store.checkpoint_key(), metadata.head, Some(&bytes))
                    .await?;
                Ok(Ok(()))
            })
            .await;
        let result = match result {
            Ok(Err(refused)) => {
                return Err(PipeError::Backend(refused.into()));
            }
            Ok(Ok(())) => Ok(()),
            Err(error) => Err(error),
        };
        result.map_err(|error| {
            if !store.transaction.recovery_required() {
                PipeError::Backend(error.into())
            } else if append.is_some() {
                PipeError::AcceptanceUnknown {
                    source: error.into(),
                }
            } else {
                PipeError::AcknowledgementUnknown {
                    source: error.into(),
                }
            }
        })
    }
}

pub(super) struct WakeOnDrop<'a>(pub(super) &'a Notify);
impl Drop for WakeOnDrop<'_> {
    fn drop(&mut self) {
        self.0.notify_waiters();
    }
}

#[async_trait]
impl ResourceCleanup for QosChannel {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.closed.store(true, Ordering::Release);
        self.changed.notify_waiters();
        if let Some(store) = self.storage()? {
            store.transaction.cancel_retirement()?;
        }
        let mut state = self.state.lock().await;
        if let Some(store) = self.storage()? {
            store.transaction.shutdown().await?;
        }
        state.contexts.clear();
        state.timing_floor = None;
        self.persistent.lock_checked("QoS storage")?.take();
        Ok(())
    }
}

impl QosChannel {
    // INVARIANT: the durable pipe checked at open that its transaction has the resources
    // it uses.
    #[allow(clippy::expect_used)]
    /// Permanently delete this journal: retained records, subscriber cursors,
    /// producer sessions, receipts and component state are removed in one
    /// transaction, then the
    /// channel closes and releases its storage like
    /// [`ResourceCleanup::shutdown`]. Reconstructing over the same storage
    /// opens an empty journal. Repeating the call after success is a no-op.
    /// Shared journals belong to their storage group and are refused.
    pub async fn erase(&self) -> Result<(), PipeError> {
        if self.shared.is_some() {
            return Err(backend(
                "a shared QoS journal is erased only with its storage group",
            ));
        }
        self.closed.store(true, Ordering::Release);
        self.changed.notify_waiters();
        let mut state = self.state.lock().await;
        if let Some(store) = self.storage()? {
            store
                .transaction
                .run(async {
                    let resources = store.transaction.resources();
                    resources
                        .outbox_writer()
                        .expect("validated transaction")
                        .clear(&store.key)
                        .await?;
                    resources
                        .checkpoint_store()
                        .expect("validated transaction")
                        .stage_clear_checkpoints()
                        .await?;
                    resources.indexes().element_index.clear().await?;
                    Ok(())
                })
                .await
                .map_err(|error| PipeError::Backend(error.into()))?;
            store
                .transaction
                .cancel_retirement()
                .map_err(|error| PipeError::Backend(error.into()))?;
            store
                .transaction
                .shutdown()
                .await
                .map_err(|error| PipeError::Backend(error.into()))?;
        }
        state.entries.clear();
        state.contexts.clear();
        state.timing_floor = None;
        state.oldest = None;
        state.retained = 0;
        state.source_position = None;
        self.persistent.lock_checked("QoS storage")?.take();
        Ok(())
    }
}
