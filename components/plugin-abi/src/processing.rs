// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host-owned processing sessions for continuous models: each operation runs
//! inside a Host transaction over the continuous model's indexes and progress.

use crate::*;

/// The most records an `OUTBOX_READ_PAGE` request returns.
pub const MAX_OUTBOX_PAGE_RECORDS: usize = 1024;
/// The most records a `LIVE_ROWS_READ_PAGE` request returns.
pub const MAX_LIVE_RESULT_PAGE_RECORDS: usize = 1024;

/// A retained host capability. Each accepted operation is driven within the
/// actual host-owned transaction; the plugin cannot commit it independently.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Processing {
    /// The table's version header.
    pub header: Header,
    /// Host-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Runs one [`ProcessingWork`] inside a Host transaction; on success the
    /// out handle owns the operation.
    ///
    /// The Host copies and retains `work` before returning.
    pub run: Option<
        unsafe extern "C" fn(*mut c_void, *const ProcessingWork, *mut OperationHandle) -> Status,
    >,
}

/// Processing with component-local scheduled work.
///
/// A negotiated extension of [`Processing`], which is unchanged: only
/// factories declaring `scheduled_processing` receive this exact header.
/// Observation is read-only and never opens a transaction or consumes work.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ScheduledProcessing {
    /// The base processing table.
    pub processing: Processing,
    /// Begins a read-only [`schedule_observation`] of the component's schedule; on
    /// success the out handle owns the operation.
    pub observe: Option<unsafe extern "C" fn(*mut c_void, u32, *mut OperationHandle) -> Status>,
}

/// Observation codes of [`ScheduledProcessing::observe`].
pub mod schedule_observation {
    /// Completes when the component's schedule changes or work becomes due.
    pub const WAIT: u32 = 1;
    /// Returns the earliest due time of the component's scheduled work.
    pub const NEXT_DEADLINE: u32 = 2;
}

/// One plugin-owned unit of processing work.
///
/// The Host calls `begin` once while its transaction is active and revokes
/// the supplied state table when the transaction ends.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ProcessingWork {
    /// The table's version header.
    pub header: Header,
    /// Plugin-owned state passed to every callback.
    pub context: *mut c_void,
    /// Adds a reference to `context`, for a copy kept after the call.
    pub retain: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Releases a reference taken with `retain`.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Begins the work inside the Host's transaction, with a borrowed state table
    /// the Host revokes when the transaction ends; on success the out handle owns
    /// the operation.
    pub begin: Option<
        unsafe extern "C" fn(*mut c_void, *const Transaction, *mut OperationHandle) -> Status,
    >,
}

/// Processing work with an output mode.
///
/// [`ProcessingWork`] stays unchanged; callers pass this larger table only for
/// the negotiated durable-output profile.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OutputProcessingWork {
    /// The base work table.
    pub work: ProcessingWork,
    /// [`OUTPUT_WORK`] or [`DEFERRED_PROGRESS_WORK`].
    pub mode: u32,
}

/// Commits evaluation, input and output state together.
pub const OUTPUT_WORK: u32 = 1;
/// Commits evaluation and input state but defers its progress until a later
/// output operation resumes it (`INPUT_PROGRESS_RESUME`). Requires non_atomic_publication.
pub const DEFERRED_PROGRESS_WORK: u32 = 2;

/// Request codes a [`ProcessingWork`] sends through its borrowed
/// [`Transaction`].
pub mod request {
    /// Reads an element from the element index.
    pub const GET_ELEMENT: u32 = 1;
    /// Writes an element and its slot memberships to the element index.
    pub const SET_ELEMENT: u32 = 2;
    /// Deletes an element from the element index.
    pub const DELETE_ELEMENT: u32 = 3;
    /// Reads an element by reference within one slot.
    pub const GET_SLOT_ELEMENT: u32 = 4;
    /// Configures the element index joins.
    pub const SET_JOINS: u32 = 5;
    /// Clears the element index.
    pub const CLEAR_ELEMENTS: u32 = 6;
    /// Reads an archived element version as of a time.
    pub const GET_ARCHIVE_ELEMENT: u32 = 7;
    /// Clears the element archive.
    pub const CLEAR_ARCHIVE: u32 = 8;
    /// Schedules a future element evaluation in the future queue.
    pub const FUTURE_PUSH: u32 = 9;
    /// Removes scheduled future evaluations by position and signature.
    pub const FUTURE_REMOVE: u32 = 10;
    /// Removes and returns the earliest due future evaluation.
    pub const FUTURE_POP: u32 = 11;
    /// Returns the due time of the earliest future evaluation.
    pub const FUTURE_PEEK: u32 = 12;
    /// Clears the future queue.
    pub const FUTURE_CLEAR: u32 = 13;
    /// Reads an aggregation accumulator from the result index.
    pub const RESULT_GET: u32 = 14;
    /// Writes or removes an aggregation accumulator in the result index.
    pub const RESULT_SET: u32 = 15;
    /// Opens a stream of the elements in a slot, read with `SLOT_NEXT`.
    pub const SLOT_OPEN: u32 = 16;
    /// Opens a stream of a slot's elements with an inbound relation to an element.
    pub const SLOT_INBOUND_OPEN: u32 = 17;
    /// Opens a stream of a slot's elements with an outbound relation to an element.
    pub const SLOT_OUTBOUND_OPEN: u32 = 18;
    /// Reads the next item of an open element stream.
    pub const SLOT_NEXT: u32 = 19;
    /// Reads the next value after a value in a sorted set.
    pub const SORTED_GET_NEXT: u32 = 20;
    /// Reads the count of a value in a sorted set.
    pub const SORTED_GET_COUNT: u32 = 21;
    /// Adjusts the count of a value in a sorted set.
    pub const SORTED_INCREMENT: u32 = 22;
    /// Returns the durability of the atomic state store.
    pub const ATOMIC_STATE_INFO: u32 = 23;
    /// Reads a named checkpoint.
    pub const CHECKPOINT_GET: u32 = 24;
    /// Stages a named checkpoint for the transaction's commit.
    pub const CHECKPOINT_STAGE: u32 = 25;
    /// Reads the committed result sequence.
    pub const RESULT_SEQUENCE_GET: u32 = 26;
    /// Stages the result sequence for the transaction's commit.
    pub const RESULT_SEQUENCE_STAGE: u32 = 27;
    /// Reads a bounded page of the output outbox.
    pub const OUTBOX_READ_PAGE: u32 = 28;
    /// Appends to the output outbox and trims entries before a sequence.
    pub const OUTBOX_APPEND_AND_TRIM: u32 = 29;
    /// Reads a bounded page of the live result rows.
    pub const LIVE_ROWS_READ_PAGE: u32 = 30;
    /// Applies mutations to the live result rows.
    pub const LIVE_ROWS_APPLY: u32 = 31;
    /// Reads the checkpoint of one input.
    pub const INPUT_CHECKPOINT_GET: u32 = 32;
    /// Stages the checkpoint of one input for the transaction's commit.
    pub const INPUT_CHECKPOINT_STAGE: u32 = 33;
    /// Recovers the committed input progress.
    pub const INPUT_PROGRESS_RECOVER: u32 = 34;
    /// Stages whether bootstrap is complete.
    pub const BOOTSTRAP_COMPLETE_STAGE: u32 = 35;
    /// Stages the transport sequence of an input stream.
    pub const INPUT_TRANSPORT_STAGE: u32 = 36;
    /// Resets the atomic state, optionally preserving bootstrap state.
    pub const ATOMIC_STATE_RESET: u32 = 37;
    /// Reads the state's reset generation.
    pub const RESET_GENERATION_GET: u32 = 38;
    /// Reads the output delivery progress.
    pub const DELIVERY_PROGRESS_GET: u32 = 39;
    /// Stages the output delivery progress for the transaction's commit.
    pub const DELIVERY_PROGRESS_STAGE: u32 = 40;
    /// Opens an archive range as a bounded element stream read with
    /// `SLOT_NEXT`.
    pub const ARCHIVE_VERSIONS_OPEN: u32 = 41;
    /// Prepares the progress of an input envelope before processing it.
    pub const INPUT_PROGRESS_PREPARE: u32 = 42;
    /// Stages the prepared input progress for the transaction's commit.
    pub const INPUT_PROGRESS_STAGE: u32 = 43;
    /// Binds an input producer to its progress key.
    pub const INPUT_PRODUCER_BIND: u32 = 44;
    /// Returns the Host's physical time for the operation.
    pub const PHYSICAL_TIME: u32 = 45;
    /// Returns which state profile (atomic, volatile, non-atomic) is bound.
    pub const STATE_INFO: u32 = 46;
    /// Resets volatile state, optionally preserving bootstrap state.
    pub const VOLATILE_STATE_RESET: u32 = 47;
    /// Returns the next output emission sequence.
    pub const NEXT_EMISSION_SEQUENCE: u32 = 48;
    /// Resumes input progress deferred by a `DEFERRED_PROGRESS_WORK`.
    pub const INPUT_PROGRESS_RESUME: u32 = 49;
    /// Begins a reset of non-atomic state.
    pub const NON_ATOMIC_RESET_BEGIN: u32 = 50;
    /// Resets non-atomic state.
    pub const NON_ATOMIC_STATE_RESET: u32 = 51;
    /// Finishes a reset of non-atomic state.
    pub const NON_ATOMIC_RESET_FINISH: u32 = 52;
    /// Validates an input envelope's progress without staging it.
    pub const INPUT_PROGRESS_VALIDATE: u32 = 53;
    /// Restores an output baseline inside the operation that performed an owned
    /// bootstrap reset. This is not delivery acknowledgement.
    pub const RESET_OUTPUT_BASELINE: u32 = 54;
    /// Schedules component-local work.
    ///
    /// The `SCHEDULE_*` requests require the negotiated
    /// [`ScheduledProcessing`](super::ScheduledProcessing) service and its
    /// atomic storage profile.
    pub const SCHEDULE_REQUEST: u32 = 55;
    /// Replaces a scheduled work item if it still matches the expected one.
    pub const SCHEDULE_REPLACE: u32 = 56;
    /// Cancels a scheduled work item if it still matches the expected one.
    pub const SCHEDULE_CANCEL: u32 = 57;
    /// Reads the scheduled work item for a key.
    pub const SCHEDULE_GET: u32 = 58;
    /// Claims the scheduled work items that are due.
    pub const SCHEDULE_CLAIM_DUE: u32 = 59;
    /// Completes a claimed scheduled work item.
    pub const SCHEDULE_COMPLETE: u32 = 60;
    /// Clears only the evaluator indexes, inside an atomic output rebuild
    /// transaction.
    pub const REBUILD_EVALUATOR: u32 = 61;
}

/// Processing-specific failure codes.
///
/// Messages for errors carrying a string
/// contain `:` followed by the original store name or provider error text.
pub mod index_error {
    /// A storage I/O failure.
    pub const IO: u32 = 1024;
    /// The store does not support the request.
    pub const NOT_SUPPORTED: u32 = 1025;
    /// The element archive is not enabled.
    pub const ARCHIVE_NOT_ENABLED: u32 = 1026;
    /// Stored data could not be decoded.
    pub const CORRUPTED_DATA: u32 = 1027;
    /// The store connection failed.
    pub const CONNECTION_FAILED: u32 = 1028;
    /// The named store does not exist.
    pub const UNKNOWN_STORE: u32 = 1029;
    /// Any other store failure.
    pub const OTHER: u32 = 1030;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processing_extension_does_not_change_base_layouts() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<Processing>(), 16 + 4 * pointer);
        assert_eq!(size_of::<ScheduledProcessing>(), 16 + 5 * pointer);
        assert_eq!(size_of::<ProcessingWork>(), 16 + 4 * pointer);
        assert_eq!(size_of::<OutputProcessingWork>(), 24 + 4 * pointer);
        assert_eq!(size_of::<ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(ABI_VERSION, "0.3.0");
    }
}
