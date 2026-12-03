// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Index requests a plugin makes inside a processing operation.

use super::*;

pub(super) struct IndexRequests<'a> {
    pub(super) component: &'a ComponentId,
    pub(super) resources: &'a IndexBundle,
    pub(super) configured_joins: AtomicBool,
    pub(super) streams: tokio::sync::Mutex<SlotStreams>,
    pub(super) progress: Option<&'a progress::Draft>,
    pub(super) output: Option<&'a output::Draft>,
    pub(super) scheduling: Option<&'a scheduling::Draft>,
}

#[derive(Default)]
pub(super) struct SlotStreams {
    pub(super) next_id: u64,
    pub(super) active: HashMap<u64, ElementStream>,
}

impl IndexRequests<'_> {
    pub(super) fn checkpoint_store(
        &self,
    ) -> anyhow::Result<Arc<dyn drasi_core::interface::CheckpointStore>> {
        match self.progress {
            Some(progress) => progress.checkpoint_store(self.resources),
            None => self
                .resources
                .checkpoint_store()
                .cloned()
                .context("missing processing checkpoint store"),
        }
    }

    pub(super) async fn store_stream(&self, stream: ElementStream) -> anyhow::Result<Vec<u8>> {
        let mut streams = self.streams.lock().await;
        let id = streams.next_id;
        streams.next_id = id
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("slot stream identifiers exhausted"))?;
        streams.active.insert(id, stream);
        wire::encode(&id)
    }
}
#[async_trait::async_trait]
impl RequestHandler for IndexRequests<'_> {
    async fn apply(&self, code: u32, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        if (request::SCHEDULE_REQUEST..=request::SCHEDULE_COMPLETE).contains(&code) {
            return self
                .scheduling
                .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?
                .apply(self.resources, code, input)
                .await;
        }
        anyhow::ensure!(
            self.scheduling.is_none() || !matches!(code,
                request::FUTURE_PUSH..=request::FUTURE_POP
                | request::FUTURE_CLEAR
                | request::ATOMIC_STATE_RESET
                | request::REBUILD_EVALUATOR
            ),
            "scheduled processing owns its queue and checkpoint; use the typed scheduling operations"
        );
        let volatile = self.progress.is_some_and(progress::Draft::is_volatile);
        let non_atomic = self.progress.is_some_and(progress::Draft::is_non_atomic);
        let volatile_operation = matches!(code,
            request::CHECKPOINT_GET..=request::RESULT_SEQUENCE_STAGE
            | request::INPUT_CHECKPOINT_GET..=request::INPUT_TRANSPORT_STAGE
            | request::RESET_GENERATION_GET
            | request::INPUT_PROGRESS_PREPARE..=request::INPUT_PRODUCER_BIND
            | request::INPUT_PROGRESS_VALIDATE
        );
        if matches!(code,
            request::ATOMIC_STATE_INFO..=request::DELIVERY_PROGRESS_STAGE
            | request::INPUT_PROGRESS_PREPARE..=request::INPUT_PRODUCER_BIND
            | request::INPUT_PROGRESS_VALIDATE
            | request::RESET_OUTPUT_BASELINE
        ) && !(volatile && volatile_operation
            || non_atomic
                && matches!(code,
                    request::CHECKPOINT_GET..=request::INPUT_TRANSPORT_STAGE
                    | request::RESET_GENERATION_GET..=request::DELIVERY_PROGRESS_STAGE
                    | request::INPUT_PROGRESS_PREPARE..=request::INPUT_PRODUCER_BIND
                    | request::INPUT_PROGRESS_VALIDATE
                    | request::RESET_OUTPUT_BASELINE
                ))
        {
            match self.resources.atomic_result_transaction() {
                Ok(_) => {}
                Err(
                    QueryExecutionError::AtomicOutputUnsupported
                    | QueryExecutionError::TransactionMismatch,
                ) => {
                    return Err(index_error_to_failure(&IndexError::NotSupported).into());
                }
                Err(error) => return Err(error.into()),
            }
        }
        let index = &self.resources.indexes().element_index;
        match code {
            request::NON_ATOMIC_RESET_BEGIN | request::NON_ATOMIC_STATE_RESET => {
                anyhow::ensure!(
                    non_atomic,
                    "non-atomic reset requires its negotiated profile"
                );
                let preserve: bool = wire::decode(input)?;
                let progress = self.progress.context("missing non-atomic progress")?;
                let output = self.output.context("missing non-atomic output owner")?;
                output
                    .validate_reset(self.resources, self.component, preserve)
                    .await?;
                let generation = if code == request::NON_ATOMIC_RESET_BEGIN {
                    reset::begin_non_atomic(self.resources, self.component, progress, preserve)
                        .await?
                } else {
                    let generation =
                        reset::reset_non_atomic(self.resources, self.component, progress, preserve)
                            .await?;
                    output.reset(preserve)?;
                    generation
                };
                wire::encode(&generation)
            }
            request::NON_ATOMIC_RESET_FINISH => {
                wire::decode::<()>(input)?;
                anyhow::ensure!(
                    non_atomic,
                    "non-atomic reset requires its negotiated profile"
                );
                reset::finish_non_atomic(
                    self.resources,
                    self.component,
                    self.progress.context("missing reset progress")?,
                )
                .await?;
                wire::encode(&())
            }
            request::INPUT_PROGRESS_RESUME => {
                wire::decode::<()>(input)?;
                self.progress
                    .context("input progress is unavailable")?
                    .resume()?;
                wire::encode(&())
            }
            request::NEXT_EMISSION_SEQUENCE => {
                let stored: u64 = wire::decode(input)?;
                let sequence = match self.progress {
                    Some(progress) => progress.next_emission(stored)?,
                    None => stored
                        .checked_add(1)
                        .context("emission sequence exhausted")?,
                };
                wire::encode(&sequence)
            }
            request::STATE_INFO => {
                wire::decode::<()>(input)?;
                wire::encode(&drasi_plugin_sdk::__host::processing::ProcessingStateInfo {
                    atomic: self.resources.atomic_result_transaction().is_ok(),
                    volatile,
                    non_atomic_publication: self
                        .progress
                        .is_some_and(progress::Draft::is_non_atomic),
                    non_atomic_reset: if non_atomic {
                        reset::non_atomic_info(self.resources, self.component).await?
                    } else {
                        None
                    },
                    durability: self.resources.durability(),
                    persistent_checkpoints: self
                        .resources
                        .checkpoint_store()
                        .is_some_and(|store| store.is_persistent()),
                })
            }
            request::VOLATILE_STATE_RESET => {
                let preserve = wire::decode(input)?;
                anyhow::ensure!(
                    volatile,
                    "volatile reset requires an explicitly volatile processing profile"
                );
                let generation = reset::reset_volatile(
                    self.resources,
                    self.component,
                    self.progress.context("volatile progress")?,
                    preserve,
                )
                .await?;
                wire::encode(&generation)
            }
            request::PHYSICAL_TIME => {
                wire::decode::<()>(input)?;
                let now = match (self.scheduling, self.progress) {
                    (Some(scheduling), _) => scheduling.physical_time()?,
                    (None, Some(progress)) => progress.physical_time()?,
                    (None, None) => u64::try_from(chrono::Utc::now().timestamp_millis())?,
                };
                wire::encode(&now)
            }
            request::INPUT_PROGRESS_PREPARE | request::INPUT_PROGRESS_VALIDATE => {
                let input: wire::Envelope = wire::decode(input)?;
                let codec = wire::codec(&[drasi_contracts::GraphChangeCodec::schema()])?;
                let input = input.into_input(&codec)?;
                let progress = self
                    .progress
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?;
                let decision = if code == request::INPUT_PROGRESS_VALIDATE {
                    progress.validate_input(self.resources, input).await?
                } else {
                    progress.prepare_input(self.resources, input).await?
                };
                wire::encode(&decision)
            }
            request::INPUT_PROGRESS_STAGE => {
                wire::decode::<()>(input)?;
                self.progress
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?
                    .stage_prepared_input(self.resources)
                    .await?;
                wire::encode(&())
            }
            request::INPUT_PRODUCER_BIND => {
                let (producer, key) = wire::decode(input)?;
                self.progress
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?
                    .bind_producer(self.resources, producer, key)
                    .await?;
                wire::encode(&())
            }
            request::DELIVERY_PROGRESS_GET => {
                wire::decode::<()>(input)?;
                wire::encode(
                    &self
                        .output
                        .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?
                        .read(self.resources, self.component)
                        .await?,
                )
            }
            request::DELIVERY_PROGRESS_STAGE => {
                let sequence = wire::decode(input)?;
                self.output
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?
                    .stage_delivery(self.resources, self.component, sequence)
                    .await?;
                wire::encode(&())
            }
            request::RESET_GENERATION_GET => {
                wire::decode::<()>(input)?;
                let value = self
                    .checkpoint_store()?
                    .read_checkpoint(&CheckpointKey::Metadata(progress::RESET_GENERATION.into()))
                    .await?;
                if let Some(value) = &value {
                    anyhow::ensure!(
                        value.sequence > 0 && value.source_position.is_none(),
                        "invalid processing reset generation"
                    );
                }
                let mut generation = value.map(|value| value.sequence);
                if non_atomic {
                    if let Some(marker) =
                        reset::non_atomic_info(self.resources, self.component).await?
                    {
                        generation = Some(
                            generation
                                .map_or(marker.generation, |value| value.max(marker.generation)),
                        );
                    }
                }
                wire::encode(&generation)
            }
            request::REBUILD_EVALUATOR => {
                wire::decode::<()>(input)?;
                anyhow::ensure!(
                    !volatile && !non_atomic,
                    "rebuild requires atomic persistent processing"
                );
                self.resources.atomic_result_transaction()?;
                self.progress
                    .context("missing rebuild progress")?
                    .ensure_resettable(false)?;
                self.output
                    .context("missing rebuild output owner")?
                    .validate_rebuild(self.resources, self.component)
                    .await?;
                reset::clear_indexes(self.resources).await?;
                wire::encode(&())
            }
            request::ATOMIC_STATE_RESET => {
                let preserve_bootstrap = wire::decode(input)?;
                if let Some(output) = self.output {
                    output
                        .validate_reset(self.resources, self.component, preserve_bootstrap)
                        .await?;
                }
                let progress = self
                    .progress
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?;
                let generation =
                    reset::reset(self.resources, self.component, progress, preserve_bootstrap)
                        .await?;
                if let Some(output) = self.output {
                    output.reset(preserve_bootstrap)?;
                }
                wire::encode(&generation)
            }
            request::RESET_OUTPUT_BASELINE => {
                let sequence = wire::decode(input)?;
                self.progress
                    .context("missing reset progress")?
                    .ensure_resettable(true)?;
                self.output
                    .context("missing reset output owner")?
                    .initialize_reset_output(self.resources, self.component, sequence)
                    .await?;
                wire::encode(&())
            }
            request::INPUT_PROGRESS_RECOVER => {
                wire::decode::<()>(input)?;
                self.progress
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?
                    .recover(self.resources)
                    .await?;
                wire::encode(&())
            }
            request::INPUT_CHECKPOINT_GET => {
                let key: drasi_contracts::SourceProgressKey = wire::decode(input)?;
                let progress = self
                    .progress
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?;
                let checkpoint = self
                    .checkpoint_store()?
                    .read_checkpoint(&progress.key(&key)?)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&checkpoint.map(|value| {
                    (
                        value.sequence,
                        value.source_position.map(|position| position.to_vec()),
                    )
                }))
            }
            request::INPUT_CHECKPOINT_STAGE => {
                let (key, sequence, position, transport): (
                    drasi_contracts::SourceProgressKey,
                    u64,
                    Option<Vec<u8>>,
                    Option<(drasi_contracts::StreamId, u64)>,
                ) = wire::decode(input)?;
                self.progress
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?
                    .stage(
                        self.resources,
                        key,
                        drasi_core::interface::SourceCheckpoint::new(
                            sequence,
                            position.map(Into::into),
                        ),
                        transport,
                    )
                    .await?;
                wire::encode(&())
            }
            request::INPUT_TRANSPORT_STAGE => {
                let (stream, sequence) = wire::decode(input)?;
                self.progress
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?
                    .stage_transport(self.resources, stream, sequence)
                    .await?;
                wire::encode(&())
            }
            request::BOOTSTRAP_COMPLETE_STAGE => {
                let complete = wire::decode(input)?;
                self.progress
                    .ok_or_else(|| index_error_to_failure(&IndexError::NotSupported))?
                    .stage_bootstrap(self.resources, complete)
                    .await?;
                wire::encode(&())
            }
            request::LIVE_ROWS_READ_PAGE => {
                let (after, limits): (Option<u64>, OutboxPageLimits) = wire::decode(input)?;
                anyhow::ensure!(
                    limits.max_records.get() <= MAX_LIVE_RESULT_PAGE_RECORDS
                        && limits.max_bytes.get() <= abi::MAX_MESSAGE_BYTES,
                    "live-result page exceeds the record or frame budget"
                );
                let page = self
                    .resources
                    .live_results_writer()
                    .context("validated atomic live results")?
                    .read_page(self.component, after, limits)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                limits
                    .validate_page(&page)
                    .map_err(|error| index_error_to_failure(&error))?;
                let mut previous = after;
                for (signature, _) in &page {
                    if previous.is_some_and(|previous| *signature <= previous) {
                        return Err(index_error_to_failure(&IndexError::CorruptedData).into());
                    }
                    previous = Some(*signature);
                }
                wire::encode(&page)
            }
            request::LIVE_ROWS_APPLY => {
                let owned: Vec<(u64, Option<Vec<u8>>)> = wire::decode(input)?;
                let mutations: Vec<_> = owned
                    .iter()
                    .map(|(signature, data)| RowMutation {
                        row_signature: *signature,
                        data: data.as_deref(),
                    })
                    .collect();
                self.resources
                    .live_results_writer()
                    .context("validated atomic live results")?
                    .apply_mutations(self.component, &mutations)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::ATOMIC_STATE_INFO => {
                wire::decode::<()>(input)?;
                wire::encode(&AtomicStateInfo {
                    durability: self.resources.durability(),
                    persistent_checkpoints: self
                        .resources
                        .checkpoint_store()
                        .context("validated atomic checkpoint")?
                        .is_persistent(),
                })
            }
            request::CHECKPOINT_GET => {
                let key: String = wire::decode(input)?;
                let checkpoint = self
                    .checkpoint_store()?
                    .read_checkpoint(&CheckpointKey::Metadata(key))
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&checkpoint.map(|value| {
                    (
                        value.sequence,
                        value.source_position.map(|position| position.to_vec()),
                    )
                }))
            }
            request::CHECKPOINT_STAGE => {
                let (key, sequence, position): (String, u64, Option<Vec<u8>>) =
                    wire::decode(input)?;
                anyhow::ensure!(
                    !progress::reserved(&key)
                        && !output::reserved(&key)
                        && !scheduling::reserved(&key),
                    "owned checkpoints require the typed progress operation"
                );
                let position = position.map(bytes::Bytes::from);
                self.checkpoint_store()?
                    .stage_checkpoint(&CheckpointKey::Metadata(key), sequence, position.as_ref())
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::RESULT_SEQUENCE_GET => {
                wire::decode::<()>(input)?;
                wire::encode(
                    &self
                        .checkpoint_store()?
                        .read_result_sequence(&OutputPartition::Component(self.component.clone()))
                        .await
                        .map_err(|error| index_error_to_failure(&error))?,
                )
            }
            request::RESULT_SEQUENCE_STAGE => {
                let sequence: u64 = wire::decode(input)?;
                if let Some(output) = self.output {
                    output
                        .stage_head(self.resources, self.component, sequence)
                        .await?;
                }
                self.checkpoint_store()?
                    .stage_result_sequence(
                        &OutputPartition::Component(self.component.clone()),
                        sequence,
                    )
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::OUTBOX_READ_PAGE => {
                let (after, limits): (u64, OutboxPageLimits) = wire::decode(input)?;
                anyhow::ensure!(
                    limits.max_records.get() <= MAX_OUTBOX_PAGE_RECORDS
                        && limits.max_bytes.get() <= abi::MAX_MESSAGE_BYTES,
                    "outbox page exceeds the record or frame budget"
                );
                let page = self
                    .resources
                    .outbox_writer()
                    .context("validated atomic outbox")?
                    .read_page(
                        &OutputPartition::Component(self.component.clone()),
                        after,
                        limits,
                    )
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                limits
                    .validate_page(&page)
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&page)
            }
            request::OUTBOX_APPEND_AND_TRIM => {
                let (sequence, data, retain_from): (u64, Vec<u8>, u64) = wire::decode(input)?;
                let envelope = if let Some(output) = self.output {
                    output
                        .validate_append(self.resources, self.component)
                        .await?;
                    Some(output.prepare_emission(sequence, &data)?)
                } else {
                    None
                };
                let removed = self
                    .resources
                    .outbox_writer()
                    .context("validated atomic outbox")?
                    .append_and_trim(
                        &OutputPartition::Component(self.component.clone()),
                        sequence,
                        &data,
                        retain_from,
                    )
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                if let (Some(output), Some(envelope)) = (self.output, envelope) {
                    output.record_emission(envelope)?;
                }
                wire::encode(&removed)
            }
            request::GET_ELEMENT => {
                let reference: ElementReference = wire::decode(input)?;
                wire::encode(
                    &index
                        .get_element(&reference)
                        .await
                        .map_err(|error| index_error_to_failure(&error))?
                        .as_deref(),
                )
            }
            request::SET_ELEMENT => {
                let (element, slots): (Element, Vec<usize>) = wire::decode(input)?;
                index
                    .set_element(&element, &slots)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::DELETE_ELEMENT => {
                let reference: ElementReference = wire::decode(input)?;
                index
                    .delete_element(&reference)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::GET_SLOT_ELEMENT => {
                let (slot, reference): (usize, ElementReference) = wire::decode(input)?;
                wire::encode(
                    &index
                        .get_slot_element_by_ref(slot, &reference)
                        .await
                        .map_err(|error| index_error_to_failure(&error))?
                        .as_deref(),
                )
            }
            request::SET_JOINS => {
                let joins: Vec<IndexJoin> = wire::decode(input)?;
                self.configured_joins.store(true, Ordering::Release);
                index
                    .set_joins(&joins)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::CLEAR_ELEMENTS => {
                wire::decode::<()>(input)?;
                index
                    .clear()
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::GET_ARCHIVE_ELEMENT => {
                let (reference, time): (ElementReference, ElementTimestamp) = wire::decode(input)?;
                wire::encode(
                    &self
                        .resources
                        .indexes()
                        .archive_index
                        .get_element_as_at(&reference, time)
                        .await
                        .map_err(|error| index_error_to_failure(&error))?
                        .as_deref(),
                )
            }
            request::CLEAR_ARCHIVE => {
                wire::decode::<()>(input)?;
                self.resources
                    .indexes()
                    .archive_index
                    .clear()
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::ARCHIVE_VERSIONS_OPEN => {
                let (reference, from, to, previous): (
                    ElementReference,
                    ElementTimestamp,
                    ElementTimestamp,
                    bool,
                ) = wire::decode(input)?;
                let stream = self
                    .resources
                    .indexes()
                    .archive_index
                    .get_element_versions(
                        &reference,
                        TimestampRange {
                            from: if previous {
                                TimestampBound::StartFromPrevious(from)
                            } else {
                                TimestampBound::Included(from)
                            },
                            to,
                        },
                    )
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                self.store_stream(stream).await
            }
            request::FUTURE_PUSH => {
                let (push_type, position, signature, reference, original_time, due_time): (
                    PushType,
                    usize,
                    u64,
                    ElementReference,
                    ElementTimestamp,
                    ElementTimestamp,
                ) = wire::decode(input)?;
                wire::encode(
                    &self
                        .resources
                        .indexes()
                        .future_queue
                        .push(
                            push_type,
                            position,
                            signature,
                            &reference,
                            original_time,
                            due_time,
                        )
                        .await
                        .map_err(|error| index_error_to_failure(&error))?,
                )
            }
            request::FUTURE_REMOVE => {
                let (position, signature): (usize, u64) = wire::decode(input)?;
                self.resources
                    .indexes()
                    .future_queue
                    .remove(position, signature)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::FUTURE_POP => {
                wire::decode::<()>(input)?;
                wire::encode(
                    &self
                        .resources
                        .indexes()
                        .future_queue
                        .pop()
                        .await
                        .map_err(|error| index_error_to_failure(&error))?,
                )
            }
            request::FUTURE_PEEK => {
                wire::decode::<()>(input)?;
                wire::encode(
                    &self
                        .resources
                        .indexes()
                        .future_queue
                        .peek_due_time()
                        .await
                        .map_err(|error| index_error_to_failure(&error))?,
                )
            }
            request::FUTURE_CLEAR => {
                wire::decode::<()>(input)?;
                self.resources
                    .indexes()
                    .future_queue
                    .clear()
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::RESULT_GET => {
                let (key, owner): (ResultKey, ResultOwner) = wire::decode(input)?;
                wire::encode(
                    &self
                        .resources
                        .indexes()
                        .result_index
                        .get(&key, &owner)
                        .await
                        .map_err(|error| index_error_to_failure(&error))?,
                )
            }
            request::RESULT_SET => {
                let (key, owner, value): (ResultKey, ResultOwner, Option<ValueAccumulator>) =
                    wire::decode(input)?;
                self.resources
                    .indexes()
                    .result_index
                    .set(key, owner, value)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            request::SLOT_OPEN => {
                let slot: usize = wire::decode(input)?;
                let stream = index
                    .get_slot_elements(slot)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                self.store_stream(stream).await
            }
            request::SLOT_INBOUND_OPEN | request::SLOT_OUTBOUND_OPEN => {
                let (slot, reference): (usize, ElementReference) = wire::decode(input)?;
                let stream = if code == request::SLOT_INBOUND_OPEN {
                    index.get_slot_elements_by_inbound(slot, &reference).await
                } else {
                    index.get_slot_elements_by_outbound(slot, &reference).await
                }
                .map_err(|error| index_error_to_failure(&error))?;
                self.store_stream(stream).await
            }
            request::SLOT_NEXT => {
                let id: u64 = wire::decode(input)?;
                let mut streams = self.streams.lock().await;
                let stream = streams
                    .active
                    .get_mut(&id)
                    .ok_or_else(|| anyhow::anyhow!("unknown slot stream"))?;
                match stream.next().await {
                    Some(Ok(element)) => wire::encode(&Some(element.as_ref())),
                    Some(Err(error)) => Err(index_error_to_failure(&error).into()),
                    None => {
                        streams.active.remove(&id);
                        wire::encode(&Option::<&Element>::None)
                    }
                }
            }
            request::SORTED_GET_NEXT => {
                let (set, bits): (u64, Option<u64>) = wire::decode(input)?;
                let value = bits.map(|bits| OrderedFloat(f64::from_bits(bits)));
                let next = self
                    .resources
                    .indexes()
                    .result_index
                    .get_next(set, value)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?
                    .map(|(value, count)| (value.0.to_bits(), count));
                wire::encode(&next)
            }
            request::SORTED_GET_COUNT => {
                let (set, bits): (u64, u64) = wire::decode(input)?;
                let count = self
                    .resources
                    .indexes()
                    .result_index
                    .get_value_count(set, OrderedFloat(f64::from_bits(bits)))
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&count)
            }
            request::SORTED_INCREMENT => {
                let (set, bits, delta): (u64, u64, isize) = wire::decode(input)?;
                self.resources
                    .indexes()
                    .result_index
                    .increment_value_count(set, OrderedFloat(f64::from_bits(bits)), delta)
                    .await
                    .map_err(|error| index_error_to_failure(&error))?;
                wire::encode(&())
            }
            _ => anyhow::bail!("unsupported indexed processing request"),
        }
    }
}
