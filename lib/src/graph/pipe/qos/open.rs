// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Opening volatile, persistent and shared QoS channels, and loading persisted state.

use super::*;

impl QosChannel {
    pub fn volatile(definition: QosChannelDefinition) -> Result<Arc<Self>, PipeError> {
        Self::volatile_options(definition, None)
    }

    pub fn volatile_with_byte_budget(
        definition: QosChannelDefinition,
        max_bytes: NonZeroUsize,
    ) -> Result<Arc<Self>, PipeError> {
        Self::volatile_options(definition, Some(max_bytes))
    }

    pub(super) fn volatile_options(
        definition: QosChannelDefinition,
        max_bytes: Option<NonZeroUsize>,
    ) -> Result<Arc<Self>, PipeError> {
        definition.validate()?;
        if definition.durable {
            return Err(backend("durable QoS requires persistent storage"));
        }
        let metadata = initial(&definition);
        let observations = Arc::new(crate::observability::QueueObservations::default());
        Ok(Arc::new(Self {
            observations: observations.clone(),
            definition,
            max_bytes,
            durability: drasi_core::interface::StorageDurability::VOLATILE,
            state: Mutex::new(State {
                observations,
                contexts: BTreeMap::new(),
                timing_floor: None,
                metadata,
                entries: BTreeMap::new(),
                oldest: None,
                retained: 0,
                source_position: None,
                page_limits: None,
                budget: max_bytes.map(JournalBudget::new),
                producer_incarnation: 0,
            }),
            bindings: StdMutex::new(Bindings::default()),
            persistent: StdMutex::new(None),
            closed: AtomicBool::new(false),
            admission_bound: AtomicBool::new(false),
            replay_identity: OnceLock::new(),
            configuring_replay: AtomicBool::new(false),
            changed: Notify::new(),
            shared: None,
        }))
    }

    pub async fn persistent(
        definition: QosChannelDefinition,
        indexes: IndexBundle,
        codec: EnvelopeCodec,
        key: impl Into<String>,
    ) -> Result<Arc<Self>, PipeError> {
        Self::persistent_with_options(
            definition,
            indexes,
            codec,
            key,
            QosJournalOptions::default(),
        )
        .await
    }

    /// Require the configured recovery mode on both initial creation and reopen.
    /// A missing service setting is Disabled, not permission to load another mode.
    pub async fn persistent_with_recovery(
        definition: QosChannelDefinition,
        indexes: IndexBundle,
        codec: EnvelopeCodec,
        key: impl Into<String>,
        recovery: QosRecoveryOptions,
    ) -> Result<Arc<Self>, PipeError> {
        Self::persistent_with_options(
            definition,
            indexes,
            codec,
            key,
            QosJournalOptions {
                recovery: Some(recovery),
                max_bytes: None,
                page_limits: None,
            },
        )
        .await
    }

    pub async fn persistent_with_options(
        definition: QosChannelDefinition,
        indexes: IndexBundle,
        codec: EnvelopeCodec,
        key: impl Into<String>,
        options: QosJournalOptions,
    ) -> Result<Arc<Self>, PipeError> {
        definition.validate()?;
        if let Some(recovery) = &options.recovery {
            recovery.validate_storage(&definition, indexes.durability())?;
        }
        let key = key.into();
        drasi_contracts::data::validate_identifier("QoS journal", &key)?;
        if !definition.durable
            || !indexes
                .checkpoint_store()
                .is_some_and(|store| store.is_persistent())
        {
            return Err(backend(
                "persistent QoS requires durable checkpoints and a durable declaration",
            ));
        }
        let transaction =
            Transaction::try_new(indexes).map_err(|error| backend(error.to_string()))?;
        Self::open_persistent(definition, transaction, codec, key, None, options).await
    }

    /// A journal member of an explicitly owned storage group. Its replay record,
    /// events and cursors share the producer's transaction, not its lifetime.
    pub async fn shared(
        definition: QosChannelDefinition,
        group: &drasi_core::graph::TransactionGroup,
        journal: &str,
        codec: EnvelopeCodec,
        replay: ReplayOptions,
    ) -> Result<Arc<Self>, PipeError> {
        Self::open_shared(definition, group, journal, codec, replay, None).await
    }

    /// Bounds the decoded journal cache. Startup still validates every record
    /// under the shared storage gate, and refills exclude concurrent group writes.
    pub async fn shared_with_page_limits(
        definition: QosChannelDefinition,
        group: &drasi_core::graph::TransactionGroup,
        journal: &str,
        codec: EnvelopeCodec,
        replay: ReplayOptions,
        page_limits: OutboxPageLimits,
    ) -> Result<Arc<Self>, PipeError> {
        Self::open_shared(definition, group, journal, codec, replay, Some(page_limits)).await
    }

    pub(super) async fn open_shared(
        definition: QosChannelDefinition,
        group: &drasi_core::graph::TransactionGroup,
        journal: &str,
        codec: EnvelopeCodec,
        replay: ReplayOptions,
        page_limits: Option<OutboxPageLimits>,
    ) -> Result<Arc<Self>, PipeError> {
        definition.validate()?;
        replay.validate(&definition)?;
        group
            .durability()
            .require()
            .map_err(|error| PipeError::Backend(error.into()))?;
        let transaction = group
            .journal_transaction(journal)
            .map_err(|error| PipeError::Backend(error.into()))?;
        Self::open_persistent(
            definition,
            transaction,
            codec,
            "events".into(),
            Some(replay),
            QosJournalOptions {
                page_limits,
                ..QosJournalOptions::default()
            },
        )
        .await
    }

    pub(super) async fn open_persistent(
        definition: QosChannelDefinition,
        transaction: Transaction,
        codec: EnvelopeCodec,
        key: String,
        shared_replay: Option<ReplayOptions>,
        options: QosJournalOptions,
    ) -> Result<Arc<Self>, PipeError> {
        if shared_replay.is_some() && (options.max_bytes.is_some() || options.recovery.is_some()) {
            return Err(backend(
                "shared transactional QoS requires its own replay policy and does not support byte budgets",
            ));
        }
        let store = Arc::new(Persistent {
            transaction: Arc::new(transaction),
            key: drasi_core::interface::OutputPartition::Journal(key),
            codec,
            shared: shared_replay.is_some(),
        });
        let load = Self::load_persistent(definition, store.clone(), shared_replay, options);
        if store.shared {
            store
                .transaction
                .run(async {
                    load.await
                        .map_err(|error| drasi_core::interface::IndexError::other(error).into())
                })
                .await
                .map_err(|error| PipeError::Backend(error.into()))
        } else {
            load.await
        }
    }

    pub(super) async fn load_persistent(
        definition: QosChannelDefinition,
        store: Arc<Persistent>,
        shared_replay: Option<ReplayOptions>,
        options: QosJournalOptions,
    ) -> Result<Arc<Self>, PipeError> {
        let QosJournalOptions {
            recovery,
            max_bytes,
            page_limits,
        } = options;
        let transaction = &store.transaction;
        let key = &store.key;
        let codec = &store.codec;
        let resources = transaction.resources();
        if !resources
            .checkpoint_store()
            .is_some_and(|checkpoint| checkpoint.is_persistent())
        {
            return Err(backend("persistent QoS requires persistent checkpoints"));
        }
        let read = async {
            let saved = store.read_metadata().await?;
            let records = store.read_records(0, page_limits).await?;
            Ok::<_, drasi_core::interface::IndexError>((saved, records))
        };
        let (saved, records) = if let Some(options) = &shared_replay {
            async {
                let (mut saved, records) = read.await?;
                if saved.is_none() {
                    if !records.is_empty() {
                        return Err(drasi_core::interface::IndexError::CorruptedData);
                    }
                    let mut metadata = initial(&definition);
                    metadata.replay = Some(replay::ReplayState::new(options.clone()));
                    let bytes = Bytes::from(
                        serde_json::to_vec(&metadata)
                            .map_err(drasi_core::interface::IndexError::other)?,
                    );
                    store.stage_metadata(0, &bytes).await?;
                    saved = Some(drasi_core::interface::SourceCheckpoint::new(0, Some(bytes)));
                }
                Ok::<_, drasi_core::interface::IndexError>((saved, records))
            }
            .await
            .map_err(|error| PipeError::Backend(error.into()))?
        } else {
            read.await
                .map_err(|error| PipeError::Backend(error.into()))?
        };
        let mut metadata = match saved {
            Some(saved) => {
                let bytes = saved
                    .source_position
                    .ok_or_else(|| backend("QoS metadata is missing"))?;
                let metadata: Metadata =
                    serde_json::from_slice(&bytes).map_err(|error| backend(error.to_string()))?;
                if metadata.version != METADATA_VERSION
                    || metadata.definition.stream != definition.stream
                    || !metadata.definition.durable
                    || metadata.head != saved.sequence
                    || metadata.cursors.iter().any(|(id, cursor)| {
                        cursor.position > metadata.head
                            || drasi_contracts::data::validate_identifier("QoS subscriber", id)
                                .is_err()
                    })
                {
                    return Err(backend(
                        "QoS journal configuration or progress is inconsistent",
                    ));
                }
                metadata
            }
            None => {
                if !records.is_empty() {
                    return Err(backend("QoS records have no committed metadata"));
                }
                let mut metadata = initial(&definition);
                if let Some(recovery) = &recovery {
                    recovery.prepare(&mut metadata)?;
                }
                let bytes = Bytes::from(
                    serde_json::to_vec(&metadata).map_err(|error| backend(error.to_string()))?,
                );
                transaction
                    .run(async {
                        store.stage_metadata(0, &bytes).await?;
                        Ok(())
                    })
                    .await
                    .map_err(|error| backend(error.to_string()))?;
                metadata
            }
        };
        let recovery_changed = recovery
            .as_ref()
            .map(|recovery| recovery.prepare(&mut metadata))
            .transpose()?
            .unwrap_or(false);
        if let Some(options) = &shared_replay {
            if metadata.admission.is_some()
                || !metadata.replay.as_ref().is_some_and(|replay| {
                    replay.options() == *options && replay.identity().is_some()
                })
            {
                return Err(backend(
                    "shared QoS requires its original replay settings and journal identity",
                ));
            }
        }
        let mut entries = BTreeMap::new();
        let mut budget = max_bytes.map(JournalBudget::new);
        let mut previous: Option<u64> = None;
        let mut producer_sequence = None;
        let mut producer_incarnation = 0;
        let mut source_position = None;
        let mut retained = 0usize;
        let mut oldest = None;
        let mut replay_scan = replay::ReplayScan::default();
        if let Some(admission) = &metadata.admission {
            admission.validate(&definition, metadata.head)?;
            resources
                .durability()
                .require()
                .map_err(|error| PipeError::Backend(error.into()))?;
        }
        if let Some(replay) = &metadata.replay {
            if metadata.admission.is_some() {
                return Err(backend(
                    "client admission and output replay tracking are mutually exclusive",
                ));
            }
            replay.validate(&definition, metadata.head)?;
            resources
                .durability()
                .require()
                .map_err(|error| PipeError::Backend(error.into()))?;
        }
        let mut records = records;
        loop {
            if records.is_empty() {
                break;
            }
            let mut page = BTreeMap::new();
            for (position, bytes) in records {
                if position == 0
                    || previous.is_some_and(|previous| previous.checked_add(1) != Some(position))
                {
                    return Err(backend("QoS journal contains a sequence gap"));
                }
                let envelope = codec
                    .decode(&bytes)
                    .map_err(|error| backend(error.to_string()))?;
                if envelope.system().stream() != &definition.stream {
                    return Err(backend("QoS journal contains another producer stream"));
                }
                if let Some(admission) = &metadata.admission {
                    admission.validate_entry(position, &envelope)?;
                }
                if let Some(replay) = &metadata.replay {
                    replay.validate_entry(
                        metadata.head,
                        position,
                        &envelope,
                        codec,
                        &mut replay_scan,
                    )?;
                }
                if let Some(budget) = &mut budget {
                    budget.restore(&envelope)?;
                }
                oldest.get_or_insert(position);
                retained = retained
                    .checked_add(1)
                    .ok_or_else(|| backend("QoS retained count overflow"))?;
                producer_sequence = Some(envelope.system().sequence());
                producer_incarnation = entry_incarnation(&envelope)?;
                source_position = envelope.system().source_position().cloned();
                page.insert(position, envelope);
                previous = Some(position);
            }
            if entries.is_empty() {
                entries = page;
            }
            if page_limits.is_none() {
                break;
            }
            records = store
                .read_records(previous.unwrap_or(0), page_limits)
                .await
                .map_err(|error| PipeError::Backend(error.into()))?;
        }
        if retained > metadata.definition.capacity.get()
            || previous != (metadata.head > 0).then_some(metadata.head)
            || producer_sequence != metadata.producer_sequence
        {
            return Err(backend("QoS journal head and retained data disagree"));
        }
        if metadata.definition.retention == RetentionPolicy::Backpressure {
            if let Some(oldest) = oldest {
                if metadata
                    .cursors
                    .values()
                    .any(|cursor| !cursor.retired && cursor.position < oldest - 1)
                {
                    return Err(backend("lossless QoS journal has pruned required history"));
                }
            }
        }
        if metadata.definition != definition {
            if metadata.admission.is_some() || metadata.replay.is_some() {
                return Err(backend(
                    "receipt-tracked channel settings cannot change without an explicit migration",
                ));
            }
            // Only the settings can differ: subscribers are cursors, created
            // when their edges bind, never part of the definition.
            let first = oldest.unwrap_or(1);
            let floor = first.max(
                metadata
                    .head
                    .saturating_sub(definition.capacity.get() as u64)
                    .saturating_add(1),
            );
            if definition.retention == RetentionPolicy::Backpressure
                && metadata
                    .cursors
                    .values()
                    .any(|cursor| !cursor.retired && cursor.position < floor.saturating_sub(1))
            {
                return Err(backend(
                    "QoS reconfiguration would discard required history",
                ));
            }
            metadata.definition = definition.clone();
            let bytes = Bytes::from(
                serde_json::to_vec(&metadata).map_err(|error| PipeError::Backend(error.into()))?,
            );
            transaction
                .run(async {
                    // INVARIANT: the durable pipe checked at open that its transaction has the resources
                    // it uses.
                    #[allow(clippy::expect_used)]
                    resources
                        .outbox_writer()
                        .expect("validated transaction")
                        .trim_before(key, floor)
                        .await?;
                    store.stage_metadata(metadata.head, &bytes).await?;
                    Ok(())
                })
                .await
                .map_err(|error| PipeError::Backend(error.into()))?;
            entries.retain(|position, _| *position >= floor);
            oldest = oldest.map(|oldest| oldest.max(floor));
            retained = oldest.map_or(0, |oldest| (metadata.head - oldest + 1) as usize);
            if let Some(budget) = &mut budget {
                budget.retain_last(retained);
            }
        }
        if recovery_changed {
            let bytes = Bytes::from(
                serde_json::to_vec(&metadata).map_err(|error| PipeError::Backend(error.into()))?,
            );
            transaction
                .run(async {
                    store.stage_metadata(metadata.head, &bytes).await?;
                    Ok(())
                })
                .await
                .map_err(|error| PipeError::Backend(error.into()))?;
        }
        let replay_options = metadata.replay.as_ref().map(|replay| replay.options());
        let replay_identity = metadata
            .replay
            .as_ref()
            .and_then(|replay| replay.identity())
            .map_or_else(OnceLock::new, OnceLock::from);
        let durability = resources.durability();
        let positions = metadata
            .cursors
            .iter()
            .filter(|(_, cursor)| !cursor.retired)
            .map(|(id, _)| id.clone())
            .collect();
        let observations = Arc::new(crate::observability::QueueObservations::default());
        let metadata_incarnation = metadata
            .incarnations
            .get(&metadata.definition.stream)
            .copied()
            .unwrap_or(0);
        let channel = Arc::new_cyclic(|owner| Self {
            observations: observations.clone(),
            definition,
            max_bytes,
            durability,
            state: Mutex::new(State {
                observations: observations.clone(),
                contexts: BTreeMap::new(),
                timing_floor: None,
                metadata,
                entries,
                oldest,
                retained,
                source_position,
                page_limits,
                budget,
                // Without a retained entry, the last numbering is the
                // highest the channel recorded from its producer.
                producer_incarnation: if producer_incarnation == 0 {
                    metadata_incarnation
                } else {
                    producer_incarnation
                },
            }),
            bindings: StdMutex::new(Bindings {
                positions,
                ..Bindings::default()
            }),
            persistent: StdMutex::new(Some(store)),
            closed: AtomicBool::new(false),
            admission_bound: AtomicBool::new(false),
            replay_identity,
            configuring_replay: AtomicBool::new(false),
            changed: Notify::new(),
            shared: shared_replay
                .as_ref()
                .map(|_| shared::SharedChannel::new(owner.clone())),
        });
        {
            let state = channel.state.lock().await;
            observations.set_depth(state.pending_depth());
        }
        if let Some(options) = replay_options {
            channel.enable_replay(options).await?;
        }
        Ok(channel)
    }
}
