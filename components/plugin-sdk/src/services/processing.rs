// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Scoped access to a host-owned processing transaction.

use drasi_contracts::sync::MutexExt;
use std::{
    ffi::c_void,
    future::Future,
    sync::{Arc, Mutex},
};

use drasi_contracts::{ComponentId, SourceProgressKey, StreamId};
use drasi_core_types::{
    interface::{
        FutureElementRef, IndexError, IndexJoin, OutboxPageLimits, PushType, ResultKey,
        ResultOwner, RowMutation, SourceCheckpoint, StorageDurability, ValueAccumulator,
    },
    models::{Element, ElementReference, ElementTimestamp, TimestampBound, TimestampRange},
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::{
    abi::{self, processing::*},
    services::transaction::RetainedTransaction,
    transport::{self, checked_table, take_status, Failure, OperationFuture},
    wire,
};

type ScheduleObserver =
    unsafe extern "C" fn(*mut c_void, u32, *mut abi::OperationHandle) -> abi::Status;

checked_table! {
    struct CheckedProcessing(Processing) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        run: unsafe extern "C" fn(
            *mut std::ffi::c_void,
            *const abi::processing::ProcessingWork,
            *mut abi::OperationHandle,
        ) -> abi::Status,
    }
}

struct RetainedProcessing(CheckedProcessing, Option<ScheduleObserver>);
// SAFETY: Only the producer callbacks dereference the context; retain/release are thread-safe.
unsafe impl Send for RetainedProcessing {}
// SAFETY: as for `Send` above.
unsafe impl Sync for RetainedProcessing {}
impl Drop for RetainedProcessing {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.release)(self.0.context) };
    }
}

/// The durability of the atomic state a component's processing commits to.
///
/// Evidence from the actual host-owned transaction bundle, not plugin claims.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtomicStateInfo {
    /// What the transaction's storage survives.
    pub durability: StorageDurability,
    /// Whether checkpoints persist across restarts.
    pub persistent_checkpoints: bool,
}

/// The state profile bound to a component's processing.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessingStateInfo {
    /// Whether atomic state is bound.
    pub atomic: bool,
    /// Whether the state is explicitly volatile.
    pub volatile: bool,
    /// Whether output is published after the commit (non-atomic publication).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_atomic_publication: bool,
    /// The non-atomic reset state, when that profile is bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_atomic_reset: Option<ProcessingResetInfo>,
    /// What the storage survives.
    pub durability: StorageDurability,
    /// Whether checkpoints persist across restarts.
    pub persistent_checkpoints: bool,
}

/// The state of a non-atomic reset.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessingResetInfo {
    /// The reset generation.
    pub generation: u64,
    /// Whether a reset is in progress.
    pub in_progress: bool,
}

/// Host-resolved input replay decision. Its prepared progress remains confined
/// to the current operation and must be staged before that operation succeeds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputProgressDecision {
    /// Whether the input was already processed and must be skipped.
    pub duplicate: bool,
    /// The source the input's progress belongs to, if any.
    pub source_id: Option<ComponentId>,
}

/// Host-owned storage and transaction authority for one component.
///
/// Each operation runs inside a Host transaction over the component's indexes
/// and progress.
#[derive(Clone)]
pub struct HostProcessing(Arc<RetainedProcessing>);

impl HostProcessing {
    /// Binds the Host's processing table, retaining it.
    ///
    /// # Errors
    ///
    /// Returns a `PROTOCOL` failure for an invalid or incomplete table.
    ///
    /// # Safety
    ///
    /// The table must obey the processing ABI and remain callable until released.
    pub unsafe fn from_borrowed(raw: *const Processing) -> Result<Self, Failure> {
        if raw.is_null() || !raw.is_aligned() {
            return Err(Failure::protocol("null or unaligned processing service"));
        }
        // SAFETY: every table starts with a `Header`; the pointer is non-null and aligned, and
        // only the header is read until it is accepted.
        let header = unsafe { std::ptr::read(raw.cast::<abi::Header>()) };
        let (raw, scheduling) = if header.size == std::mem::size_of::<ScheduledProcessing>() as u32
        {
            // SAFETY: the table pointer was passed for this call; `checked_table` refuses null
            // or unaligned pointers and reads only the header until it matches.
            let extended = *unsafe { checked_table(raw.cast::<ScheduledProcessing>())? };
            if extended.observe.is_none() {
                return Err(Failure::protocol("invalid scheduled processing extension"));
            }
            (extended.processing, extended.observe)
        } else {
            // SAFETY: the table pointer was passed for this call; `checked_table` refuses null
            // or unaligned pointers and reads only the header until it matches.
            (*unsafe { checked_table(raw)? }, None)
        };
        let raw = CheckedProcessing::check(raw)
            .filter(|raw| !raw.context.is_null())
            .ok_or_else(|| Failure::protocol("incomplete processing capability"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (raw.retain)(raw.context) };
        Ok(Self(Arc::new(RetainedProcessing(raw, scheduling))))
    }

    /// Returns the read-only scheduled-work observation, only when this factory negotiated
    /// the versioned scheduling extension. Mutations use the processing context.
    pub fn scheduling(&self) -> Option<crate::HostScheduling> {
        self.0 .1.map(|_| crate::HostScheduling(self.clone()))
    }

    pub(crate) async fn observe_schedule<T: DeserializeOwned>(
        &self,
        code: u32,
    ) -> anyhow::Result<T> {
        let observe = self
            .0
             .1
            .ok_or_else(|| Failure::protocol("scheduled processing was not negotiated"))?;
        let operation = {
            let mut raw = abi::OperationHandle::null();
            // SAFETY: a successful request returned this operation handle, and this side owns
            // it.
            unsafe {
                take_status(observe(self.0 .0.context, code, &mut raw))?;
                OperationFuture::new(raw)?
            }
        };
        wire::decode(&operation.await?)
    }

    /// Runs one operation inside the host's session. The host applies the
    /// provider's rollback and fencing rules. Cancellation during commit can
    /// leave an uncertain outcome; non-atomic providers can retain partial
    /// writes. State handles are revoked before this call completes.
    pub async fn run<F, Fut, T>(&self, work: F) -> anyhow::Result<T>
    where
        F: FnOnce(HostProcessingContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
        T: Serialize + DeserializeOwned + Send + 'static,
    {
        self.run_kind(work, 0).await
    }

    /// Reserves the actual shared output destinations before beginning the
    /// transaction. At most one retained output may be appended by this work.
    pub async fn run_output<F, Fut, T>(&self, work: F) -> anyhow::Result<T>
    where
        F: FnOnce(HostProcessingContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
        T: Serialize + DeserializeOwned + Send + 'static,
    {
        self.run_kind(work, OUTPUT_WORK).await
    }

    /// Commits the evaluation phase of explicit non-atomic publication without
    /// publishing consumed-input progress. Finish with run_output and
    /// resume_input_progress; intervening metadata/evaluation work is rejected.
    pub async fn run_deferred_progress<F, Fut, T>(&self, work: F) -> anyhow::Result<T>
    where
        F: FnOnce(HostProcessingContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
        T: Serialize + DeserializeOwned + Send + 'static,
    {
        self.run_kind(work, DEFERRED_PROGRESS_WORK).await
    }

    async fn run_kind<F, Fut, T>(&self, work: F, mode: u32) -> anyhow::Result<T>
    where
        F: FnOnce(HostProcessingContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
        T: Serialize + DeserializeOwned + Send + 'static,
    {
        let scope = crate::query_telemetry::WorkScope::capture();
        let operation = scope.in_scope(|| -> anyhow::Result<_> {
            let work = Arc::new(Work {
                work: Mutex::new(Some(work)),
                scope: scope.clone(),
            });
            let table = ProcessingWork {
                header: abi::Header::new::<ProcessingWork>(),
                context: Arc::as_ptr(&work).cast_mut().cast(),
                retain: Some(transport::retain_arc::<Work<F>>),
                release: Some(transport::release_arc::<Work<F>>),
                begin: Some(begin::<F, Fut, T>),
            };
            let mut operation = abi::OperationHandle::null();
            let service = &self.0 .0;
            // SAFETY: a successful request returned this operation handle, and this side owns
            // it.
            unsafe {
                let extended = OutputProcessingWork {
                    work: ProcessingWork {
                        header: abi::Header::new::<OutputProcessingWork>(),
                        ..table
                    },
                    mode,
                };
                let table = if mode == 0 { &table } else { &extended.work };
                take_status((service.run)(service.context, table, &mut operation))?;
                Ok(OperationFuture::new(operation)?)
            }
        })??;
        let bytes = operation.await.map_err(|error| {
            index_error_from_failure(&error)
                .map(anyhow::Error::new)
                .unwrap_or_else(|| match error.kind {
                    // A failure of a known kind stays that kind for the model.
                    Some(kind) => drasi_contracts::ClassifiedError::new(kind, error).into(),
                    None => anyhow::Error::new(error),
                })
        })?;
        wire::decode(&bytes)
    }
}

/// A revocable view of the active host session, not a transaction owner.
///
/// Every request fails with the store's [`IndexError`]; after the operation
/// ends, requests fail closed.
pub struct HostProcessingContext {
    transaction: RetainedTransaction,
}
impl HostProcessingContext {
    /// Persists reset intent before any independently committed state is cleared.
    pub async fn begin_non_atomic_reset(
        &self,
        preserve_bootstrap: bool,
    ) -> Result<u64, IndexError> {
        self.call(request::NON_ATOMIC_RESET_BEGIN, &preserve_bootstrap)
            .await
    }

    /// Applies a previously committed non-atomic reset intent. This operation
    /// stages checkpoint clearing; intent remains until initialization completes.
    pub async fn reset_non_atomic_state(
        &self,
        preserve_bootstrap: bool,
    ) -> Result<u64, IndexError> {
        self.call(request::NON_ATOMIC_STATE_RESET, &preserve_bootstrap)
            .await
    }

    /// Completes a non-atomic reset.
    pub async fn finish_non_atomic_reset(&self) -> Result<(), IndexError> {
        self.call(request::NON_ATOMIC_RESET_FINISH, &()).await
    }

    /// Stages publication of the preceding, already committed evaluation phase.
    /// Its progress remains invisible until this output operation commits.
    pub async fn resume_input_progress(&self) -> Result<(), IndexError> {
        self.call(request::INPUT_PROGRESS_RESUME, &()).await
    }

    /// Returns the next emission sequence, reserved from the graph's actual
    /// stream counter when one is bound, otherwise after `stored`.
    ///
    /// A failed operation may leave a transport gap, but cannot reuse a
    /// sequence.
    pub async fn next_emission_sequence(&self, stored: u64) -> Result<u64, IndexError> {
        self.call(request::NEXT_EMISSION_SEQUENCE, &stored).await
    }

    /// Returns the state profile bound to the component.
    pub async fn state_info(&self) -> Result<ProcessingStateInfo, IndexError> {
        self.call(request::STATE_INFO, &()).await
    }

    /// Returns the physical eligibility time the Host supplies, not logical
    /// event time.
    pub async fn physical_time(&self) -> Result<u64, IndexError> {
        self.call(request::PHYSICAL_TIME, &()).await
    }

    pub(crate) async fn call<I: Serialize, O: DeserializeOwned>(
        &self,
        code: u32,
        input: &I,
    ) -> Result<O, IndexError> {
        self.transaction
            .call(code, input)
            .await
            .map_err(index_call_error)
    }

    /// Returns the durability of the owner's atomic state.
    ///
    /// Rejects resources that do not share the owner's actual atomic result
    /// domain.
    pub async fn atomic_state_info(&self) -> Result<AtomicStateInfo, IndexError> {
        self.call(request::ATOMIC_STATE_INFO, &()).await
    }

    /// Prepares an input's progress and returns whether it is a duplicate; the
    /// progress must be staged before the operation succeeds.
    pub async fn prepare_input_progress(
        &self,
        input: &drasi_contracts::InputEnvelope,
    ) -> Result<InputProgressDecision, IndexError> {
        self.input_progress(input, request::INPUT_PROGRESS_PREPARE)
            .await
    }

    /// Validates the existing input protocol without staging or reserving it.
    /// Non-atomic callers use this before committing an evaluation marker.
    pub async fn validate_input_progress(
        &self,
        input: &drasi_contracts::InputEnvelope,
    ) -> Result<InputProgressDecision, IndexError> {
        self.input_progress(input, request::INPUT_PROGRESS_VALIDATE)
            .await
    }

    async fn input_progress(
        &self,
        input: &drasi_contracts::InputEnvelope,
        request: u32,
    ) -> Result<InputProgressDecision, IndexError> {
        let codec = wire::codec(&[drasi_contracts::GraphChangeCodec::schema()])
            .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
        let input = wire::Envelope::input(input, &codec)
            .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
        self.call(request, &input).await
    }

    /// Stages the progress prepared for this operation's input.
    pub async fn stage_prepared_input_progress(&self) -> Result<(), IndexError> {
        self.call(request::INPUT_PROGRESS_STAGE, &()).await
    }

    /// Binds an input producer to its progress key.
    pub async fn bind_input_producer(
        &self,
        producer: &drasi_contracts::GraphProducerIdentity,
        key: &SourceProgressKey,
    ) -> Result<(), IndexError> {
        self.call(request::INPUT_PRODUCER_BIND, &(producer, key))
            .await
    }

    /// Reads a named checkpoint.
    pub async fn read_checkpoint(&self, key: &str) -> Result<Option<SourceCheckpoint>, IndexError> {
        let value: Option<(u64, Option<Vec<u8>>)> =
            self.call(request::CHECKPOINT_GET, &key).await?;
        Ok(value
            .map(|(sequence, position)| SourceCheckpoint::new(sequence, position.map(Into::into))))
    }

    /// Reads the committed checkpoint of an input stream.
    pub async fn read_input_checkpoint(
        &self,
        stream: &StreamId,
    ) -> Result<Option<SourceCheckpoint>, IndexError> {
        self.read_progress_checkpoint(&SourceProgressKey::Stream(stream.clone()))
            .await
    }

    /// Reads the committed checkpoint of a progress key.
    pub async fn read_progress_checkpoint(
        &self,
        key: &SourceProgressKey,
    ) -> Result<Option<SourceCheckpoint>, IndexError> {
        let value: Option<(u64, Option<Vec<u8>>)> =
            self.call(request::INPUT_CHECKPOINT_GET, key).await?;
        Ok(value
            .map(|(sequence, position)| SourceCheckpoint::new(sequence, position.map(Into::into))))
    }

    /// Stages the checkpoint in this transaction. Readers observe it only after
    /// the host confirms commit, never when this state request completes.
    pub async fn stage_input_checkpoint(
        &self,
        stream: &StreamId,
        sequence: u64,
        position: Option<&[u8]>,
    ) -> Result<(), IndexError> {
        self.stage_progress_checkpoint(
            &SourceProgressKey::Stream(stream.clone()),
            sequence,
            position,
            stream,
            sequence,
        )
        .await
    }

    /// Stages the checkpoint of a progress key, with the transport sequence of
    /// the stream that carried it.
    pub async fn stage_progress_checkpoint(
        &self,
        key: &SourceProgressKey,
        sequence: u64,
        position: Option<&[u8]>,
        stream: &StreamId,
        transport_sequence: u64,
    ) -> Result<(), IndexError> {
        self.call(
            request::INPUT_CHECKPOINT_STAGE,
            &(key, sequence, position, Some((stream, transport_sequence))),
        )
        .await
    }

    /// Stages a bootstrap watermark as the checkpoint of a progress key.
    pub async fn stage_bootstrap_watermark(
        &self,
        key: &SourceProgressKey,
        sequence: u64,
        position: Option<&[u8]>,
    ) -> Result<(), IndexError> {
        self.call(
            request::INPUT_CHECKPOINT_STAGE,
            &(key, sequence, position, None::<(&StreamId, u64)>),
        )
        .await
    }

    /// Commits the initialization barrier with its source positions and rows.
    pub async fn stage_bootstrap_complete(&self, complete: bool) -> Result<(), IndexError> {
        self.call(request::BOOTSTRAP_COMPLETE_STAGE, &complete)
            .await
    }

    /// Clears this owner's indexes, projection and progress atomically before
    /// readiness. Provider intent is preserved for bootstrap retry, not deletion.
    pub async fn reset_state(&self, preserve_bootstrap: bool) -> Result<u64, IndexError> {
        self.call(request::ATOMIC_STATE_RESET, &preserve_bootstrap)
            .await
    }

    /// Starts rebuilding evaluator indexes in this output transaction. Leave
    /// committed rows, output history, delivery obligations and input cuts intact.
    pub async fn rebuild_evaluator(&self) -> Result<(), IndexError> {
        self.call(request::REBUILD_EVALUATOR, &()).await
    }

    /// Keeps the query's logical high-water mark while replacing its projection.
    /// Requires a successful bootstrap-preserving reset in this same operation.
    pub async fn initialize_reset_output(&self, sequence: u64) -> Result<(), IndexError> {
        self.call(request::RESET_OUTPUT_BASELINE, &sequence).await
    }

    /// Clears explicitly volatile state in place. Failure fences the owner;
    /// this operation never claims rollback or restart durability.
    pub async fn reset_volatile_state(&self, preserve_bootstrap: bool) -> Result<u64, IndexError> {
        self.call(request::VOLATILE_STATE_RESET, &preserve_bootstrap)
            .await
    }

    /// Returns the state's reset generation, if any.
    pub async fn reset_generation(&self) -> Result<Option<u64>, IndexError> {
        self.call(request::RESET_GENERATION_GET, &()).await
    }

    /// Reads the committed output delivery progress.
    pub async fn read_delivery_progress(&self) -> Result<Option<u64>, IndexError> {
        self.call(request::DELIVERY_PROGRESS_GET, &()).await
    }

    /// Stages the output delivery progress.
    pub async fn stage_delivery_progress(&self, sequence: u64) -> Result<(), IndexError> {
        self.call(request::DELIVERY_PROGRESS_STAGE, &sequence).await
    }

    /// Recovers the bound input's actual committed checkpoints during startup.
    /// The host publishes recovered-but-not-ready progress after this operation
    /// commits; component readiness remains a separate lifecycle boundary.
    pub async fn recover_input_progress(&self) -> Result<(), IndexError> {
        self.call(request::INPUT_PROGRESS_RECOVER, &()).await
    }

    /// Stages a named checkpoint.
    pub async fn stage_checkpoint(
        &self,
        key: &str,
        sequence: u64,
        position: Option<&[u8]>,
    ) -> Result<(), IndexError> {
        self.call(request::CHECKPOINT_STAGE, &(key, sequence, position))
            .await
    }

    /// Reads the committed result sequence.
    pub async fn read_result_sequence(&self) -> Result<Option<u64>, IndexError> {
        self.call(request::RESULT_SEQUENCE_GET, &()).await
    }

    /// Stages the result sequence.
    pub async fn stage_result_sequence(&self, sequence: u64) -> Result<(), IndexError> {
        self.call(request::RESULT_SEQUENCE_STAGE, &sequence).await
    }

    /// Reads a bounded page of the outbox after a sequence.
    pub async fn read_outbox_page(
        &self,
        after_sequence: u64,
        limits: OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        self.call(request::OUTBOX_READ_PAGE, &(after_sequence, limits))
            .await
    }

    /// Appends an outbox entry and trims entries before `retain_from`.
    pub async fn append_outbox_and_trim(
        &self,
        sequence: u64,
        data: &[u8],
        retain_from: u64,
    ) -> Result<usize, IndexError> {
        self.call(
            request::OUTBOX_APPEND_AND_TRIM,
            &(sequence, data, retain_from),
        )
        .await
    }

    /// Reads a bounded page of live result rows after a signature.
    pub async fn read_live_rows_page(
        &self,
        after_signature: Option<u64>,
        limits: OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        self.call(request::LIVE_ROWS_READ_PAGE, &(after_signature, limits))
            .await
    }

    /// Applies live result row mutations.
    pub async fn apply_live_rows(&self, mutations: &[RowMutation<'_>]) -> Result<(), IndexError> {
        let mutations: Vec<_> = mutations
            .iter()
            .map(|mutation| (mutation.row_signature, mutation.data))
            .collect();
        self.call(request::LIVE_ROWS_APPLY, &mutations).await
    }

    /// Reads an element from the element index.
    pub async fn get_element(
        &self,
        reference: &ElementReference,
    ) -> Result<Option<Element>, IndexError> {
        self.call(request::GET_ELEMENT, reference).await
    }

    /// Writes an element and the slots it fills.
    pub async fn set_element(&self, element: &Element, slots: &[usize]) -> Result<(), IndexError> {
        self.call(request::SET_ELEMENT, &(element, slots)).await
    }

    /// Deletes an element.
    pub async fn delete_element(&self, reference: &ElementReference) -> Result<(), IndexError> {
        self.call(request::DELETE_ELEMENT, reference).await
    }

    /// Reads an element by reference within one slot.
    pub async fn get_slot_element(
        &self,
        slot: usize,
        reference: &ElementReference,
    ) -> Result<Option<Element>, IndexError> {
        self.call(request::GET_SLOT_ELEMENT, &(slot, reference))
            .await
    }

    /// Configures the synthetic joins of the element index.
    pub async fn set_joins(&self, joins: &[IndexJoin]) -> Result<(), IndexError> {
        self.call(request::SET_JOINS, &joins).await
    }

    /// Clears the element index.
    pub async fn clear_elements(&self) -> Result<(), IndexError> {
        self.call(request::CLEAR_ELEMENTS, &()).await
    }

    /// Reads the version of an element current at a time.
    pub async fn get_element_as_at(
        &self,
        reference: &ElementReference,
        time: ElementTimestamp,
    ) -> Result<Option<Element>, IndexError> {
        self.call(request::GET_ARCHIVE_ELEMENT, &(reference, time))
            .await
    }

    /// Clears the element archive.
    pub async fn clear_archive(&self) -> Result<(), IndexError> {
        self.call(request::CLEAR_ARCHIVE, &()).await
    }

    /// Opens a stream of an element's archived versions in a range, read with
    /// [`next_slot`](Self::next_slot).
    pub async fn open_archive_versions(
        &self,
        reference: &ElementReference,
        range: TimestampRange<ElementTimestamp>,
    ) -> Result<u64, IndexError> {
        let (from, previous) = match range.from {
            TimestampBound::Included(from) => (from, false),
            TimestampBound::StartFromPrevious(from) => (from, true),
        };
        self.call(
            request::ARCHIVE_VERSIONS_OPEN,
            &(reference, from, range.to, previous),
        )
        .await
    }

    /// Schedules a future re-evaluation; returns whether it was added.
    pub async fn future_push(
        &self,
        push_type: PushType,
        position: usize,
        signature: u64,
        reference: &ElementReference,
        original_time: ElementTimestamp,
        due_time: ElementTimestamp,
    ) -> Result<bool, IndexError> {
        self.call(
            request::FUTURE_PUSH,
            &(
                push_type,
                position,
                signature,
                reference,
                original_time,
                due_time,
            ),
        )
        .await
    }

    /// Removes the scheduled re-evaluations of a function and group.
    pub async fn future_remove(&self, position: usize, signature: u64) -> Result<(), IndexError> {
        self.call(request::FUTURE_REMOVE, &(position, signature))
            .await
    }

    /// Removes and returns the earliest due re-evaluation.
    pub async fn future_pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        self.call(request::FUTURE_POP, &()).await
    }

    /// Returns the due time of the earliest re-evaluation.
    pub async fn future_peek(&self) -> Result<Option<ElementTimestamp>, IndexError> {
        self.call(request::FUTURE_PEEK, &()).await
    }

    /// Clears the future queue.
    pub async fn future_clear(&self) -> Result<(), IndexError> {
        self.call(request::FUTURE_CLEAR, &()).await
    }

    /// Reads an accumulator from the result index.
    pub async fn get_result(
        &self,
        key: &ResultKey,
        owner: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        self.call(request::RESULT_GET, &(key, owner)).await
    }

    /// Writes or removes an accumulator in the result index.
    pub async fn set_result(
        &self,
        key: ResultKey,
        owner: ResultOwner,
        value: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        self.call(request::RESULT_SET, &(key, owner, value)).await
    }

    /// Opens a stream of a slot's elements, read with
    /// [`next_slot`](Self::next_slot).
    pub async fn open_slot(&self, slot: usize) -> Result<u64, IndexError> {
        self.call(request::SLOT_OPEN, &slot).await
    }

    /// Opens a stream of a slot's elements connected inbound to an element.
    pub async fn open_slot_inbound(
        &self,
        slot: usize,
        reference: &ElementReference,
    ) -> Result<u64, IndexError> {
        self.call(request::SLOT_INBOUND_OPEN, &(slot, reference))
            .await
    }

    /// Opens a stream of a slot's elements connected outbound to an element.
    pub async fn open_slot_outbound(
        &self,
        slot: usize,
        reference: &ElementReference,
    ) -> Result<u64, IndexError> {
        self.call(request::SLOT_OUTBOUND_OPEN, &(slot, reference))
            .await
    }

    /// Reads the next element of an open stream, or `None` at its end.
    pub async fn next_slot(&self, stream: u64) -> Result<Option<Element>, IndexError> {
        self.call(request::SLOT_NEXT, &stream).await
    }

    /// Returns the next value after a value in a sorted set, with its count.
    pub async fn sorted_next(
        &self,
        set: u64,
        value_bits: Option<u64>,
    ) -> Result<Option<(u64, isize)>, IndexError> {
        self.call(request::SORTED_GET_NEXT, &(set, value_bits))
            .await
    }

    /// Returns the count of a value in a sorted set.
    pub async fn sorted_count(&self, set: u64, value_bits: u64) -> Result<isize, IndexError> {
        self.call(request::SORTED_GET_COUNT, &(set, value_bits))
            .await
    }

    /// Adjusts the count of a value in a sorted set.
    pub async fn sorted_increment(
        &self,
        set: u64,
        value_bits: u64,
        delta: isize,
    ) -> Result<(), IndexError> {
        self.call(request::SORTED_INCREMENT, &(set, value_bits, delta))
            .await
    }
}

/// Converts an index error to a transport failure, preserving its category
/// without transferring a Rust error object across the boundary.
pub fn index_error_to_failure(error: &IndexError) -> Failure {
    let (code, message) = match error {
        IndexError::IoError => (index_error::IO, error.to_string()),
        IndexError::NotSupported => (index_error::NOT_SUPPORTED, error.to_string()),
        IndexError::ArchiveNotEnabled => (index_error::ARCHIVE_NOT_ENABLED, error.to_string()),
        IndexError::CorruptedData => (index_error::CORRUPTED_DATA, error.to_string()),
        IndexError::ConnectionFailed(source) => {
            (index_error::CONNECTION_FAILED, format!(":{source}"))
        }
        IndexError::UnknownStore(name) => (index_error::UNKNOWN_STORE, format!(":{name}")),
        IndexError::Other(source) => (index_error::OTHER, format!(":{source}")),
    };
    Failure::new(code, message)
}

/// Restores an index error from a transport failure; only errors the
/// indexed-processing extension defines are restored.
pub fn index_error_from_failure(error: &Failure) -> Option<IndexError> {
    let detail = || error.message.strip_prefix(':');
    match error.code {
        index_error::IO => Some(IndexError::IoError),
        index_error::NOT_SUPPORTED => Some(IndexError::NotSupported),
        index_error::ARCHIVE_NOT_ENABLED => Some(IndexError::ArchiveNotEnabled),
        index_error::CORRUPTED_DATA => Some(IndexError::CorruptedData),
        index_error::CONNECTION_FAILED => Some(IndexError::connection_failed(
            std::io::Error::other(detail()?.to_owned()),
        )),
        index_error::UNKNOWN_STORE => Some(IndexError::UnknownStore(detail()?.to_owned())),
        index_error::OTHER => Some(IndexError::other(std::io::Error::other(
            detail()?.to_owned(),
        ))),
        _ => None,
    }
}

/// A Host failure as the index error a processing call returns. A failure
/// of a known kind keeps it as a typed cause, so a model that returns it
/// fails as that kind.
fn index_call_error(error: anyhow::Error) -> IndexError {
    if let Some(index) = error
        .downcast_ref::<Failure>()
        .and_then(index_error_from_failure)
    {
        return index;
    }
    if let Some(kind) = error
        .downcast_ref::<Failure>()
        .and_then(|failure| failure.kind)
    {
        return IndexError::other(drasi_contracts::ClassifiedError::new(kind, error));
    }
    IndexError::Other(error.into_boxed_dyn_error())
}

/// A failed work's result as the Host receives it. A failure of an explicit
/// kind (a [`drasi_contracts::ClassifiedError`] the Host returned, or the
/// model's own typed error) keeps its kind.
fn work_failure(error: anyhow::Error) -> Failure {
    if let Some(kind) = error.chain().find_map(drasi_contracts::cause_kind) {
        return Failure::of_kind(kind, drasi_contracts::ErrorChain(&error).to_string());
    }
    if let Some(index) = error.downcast_ref::<IndexError>() {
        if let IndexError::Other(source) = index {
            if let Some(failure) = source.downcast_ref::<Failure>() {
                return failure.clone();
            }
        }
        return index_error_to_failure(index);
    }
    Failure::from(error)
}

struct Work<F> {
    work: Mutex<Option<F>>,
    scope: crate::query_telemetry::WorkScope,
}

unsafe extern "C" fn begin<F, Fut, T>(
    context: *mut c_void,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
) -> abi::Status
where
    F: FnOnce(HostProcessingContext) -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
    T: Serialize + DeserializeOwned + Send + 'static,
{
    transport::status_boundary(|| {
        if context.is_null() || out.is_null() {
            return Err(Failure::protocol("null processing work or output"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let work = unsafe { &*context.cast::<Work<F>>() };
        let scope = work.scope.clone();
        let work = work
            .work
            .lock_checked("processing work")
            .map_err(|poisoned| Failure::failed(poisoned.to_string()))?
            .take()
            .ok_or_else(Failure::closed)?;
        // SAFETY: the other side supplied this pointer for the binding, and the ABI requires it
        // to obey that table's contract (the callee's `# Safety`).
        let transaction = unsafe { RetainedTransaction::new(transaction)? };
        let future = scope
            .in_scope(|| {
                scope.scope(async move {
                    let result = work(HostProcessingContext { transaction }).await?;
                    let bytes = wire::encode(&result)?;
                    let _: T = wire::decode(&bytes)?;
                    Ok(bytes)
                })
            })
            .map_err(|error| Failure::from(anyhow::Error::from(error)))?;
        let operation =
            transport::export_operation(async move { future.await.map_err(work_failure) }, None);
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduling_extension_requires_an_exact_versioned_table() -> anyhow::Result<()> {
        unsafe extern "C" fn retain(_: *mut c_void) {}
        unsafe extern "C" fn release(_: *mut c_void) {}
        unsafe extern "C" fn run(
            _: *mut c_void,
            _: *const ProcessingWork,
            _: *mut abi::OperationHandle,
        ) -> abi::Status {
            abi::Status::ok()
        }
        unsafe extern "C" fn observe(
            _: *mut c_void,
            _: u32,
            _: *mut abi::OperationHandle,
        ) -> abi::Status {
            abi::Status::ok()
        }
        let mut context = 0u8;
        let base = Processing {
            header: abi::Header::new::<Processing>(),
            context: (&mut context as *mut u8).cast(),
            retain: Some(retain),
            release: Some(release),
            run: Some(run),
        };
        let plain = unsafe { HostProcessing::from_borrowed(&base)? };
        assert!(plain.scheduling().is_none());
        let mut extended = ScheduledProcessing {
            processing: Processing {
                header: abi::Header::new::<ScheduledProcessing>(),
                ..base
            },
            observe: Some(observe),
        };
        assert!(
            extended.processing.header.validate::<Processing>().is_err(),
            "an older host/SDK cannot reinterpret the extended table as base processing"
        );
        let scheduled = unsafe { HostProcessing::from_borrowed(&extended.processing)? };
        assert!(scheduled.scheduling().is_some());
        extended.observe = None;
        assert!(unsafe { HostProcessing::from_borrowed(&extended.processing) }.is_err());
        Ok(())
    }

    #[test]
    fn index_failure_round_trips_error_categories() {
        let errors = [
            IndexError::IoError,
            IndexError::NotSupported,
            IndexError::ArchiveNotEnabled,
            IndexError::CorruptedData,
            IndexError::connection_failed(std::io::Error::other("connection detail")),
            IndexError::UnknownStore("missing store".into()),
            IndexError::other(std::io::Error::other("provider detail")),
            IndexError::UnknownStore(String::new()),
            IndexError::other(std::io::Error::other("")),
        ];
        for error in errors {
            assert_eq!(
                index_error_from_failure(&index_error_to_failure(&error)),
                Some(error)
            );
        }
        assert!(index_error_from_failure(&Failure::closed()).is_none());
    }
}
