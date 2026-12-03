// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Operation guards and the work items handed to the plugin's processing callbacks.

use super::*;

pub(super) struct OperationGuard(pub(super) Arc<State>);
impl Drop for OperationGuard {
    fn drop(&mut self) {
        let mut live = self.0.live.lock_recover();
        live.outstanding -= 1;
        drop(live);
        self.0.settled.notify_one();
    }
}

pub(super) struct OperationTask(pub(super) JoinHandle<Result<Vec<u8>, Failure>>);
impl OperationTask {
    pub(super) async fn result(mut self) -> Result<Vec<u8>, Failure> {
        (&mut self.0).await.map_err(|error| {
            if error.is_cancelled() {
                Failure::cancelled()
            } else {
                Failure::panicked()
            }
        })?
    }
}
impl Drop for OperationTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WorkKind {
    Processing,
    Output,
    DeferredProgress,
}

pub(super) struct Work(pub(super) ProcessingWork, pub(super) WorkKind);
// SAFETY: the pointers in this type are only passed back to the producer's callbacks, which the
// ABI requires to be callable from any thread.
unsafe impl Send for Work {}
// SAFETY: as for `Send` above.
unsafe impl Sync for Work {}
impl Drop for Work {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { self.0.release.expect("validated")(self.0.context) };
    }
}

pub(super) unsafe extern "C" fn retain(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe { Arc::increment_strong_count(context.cast::<State>()) });
}
pub(super) unsafe extern "C" fn release(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe { Arc::decrement_strong_count(context.cast::<State>()) });
}
pub(super) unsafe extern "C" fn run(
    context: *mut c_void,
    work: *const ProcessingWork,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        if context.is_null() || out.is_null() {
            return Err(Failure::protocol("null processing context or output"));
        }
        if work.is_null() || !work.is_aligned() {
            return Err(Failure::protocol("null or unaligned processing work"));
        }
        // SAFETY: every table starts with a `Header`; the pointer is non-null and aligned, and
        // only the header is read until it is accepted.
        let header = unsafe { std::ptr::read(work.cast::<abi::Header>()) };
        let (work, kind) = if header.size == std::mem::size_of::<OutputProcessingWork>() as u32 {
            // SAFETY: the table pointer was passed for this call; `checked_table` refuses null
            // or unaligned pointers and reads only the header until it matches.
            let extended = *unsafe { checked_table(work.cast::<OutputProcessingWork>())? };
            let kind = match extended.mode {
                OUTPUT_WORK => WorkKind::Output,
                DEFERRED_PROGRESS_WORK => WorkKind::DeferredProgress,
                _ => return Err(Failure::protocol("invalid output processing mode")),
            };
            (extended.work, kind)
        } else {
            // SAFETY: the table pointer was passed for this call; `checked_table` refuses null
            // or unaligned pointers and reads only the header until it matches.
            (*unsafe { checked_table(work)? }, WorkKind::Processing)
        };
        if work.context.is_null()
            || work.retain.is_none()
            || work.release.is_none()
            || work.begin.is_none()
        {
            return Err(Failure::protocol("incomplete processing work"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { &*context.cast::<State>() };
        if kind == WorkKind::DeferredProgress
            && !state
                .progress
                .as_ref()
                .is_some_and(|progress| progress.is_non_atomic())
        {
            return Err(Failure::protocol(
                "deferred progress requires negotiated non-atomic publication",
            ));
        }
        if kind == WorkKind::Output
            && state.output.is_none()
            && !state
                .progress
                .as_ref()
                .is_some_and(|progress| progress.is_volatile())
        {
            return Err(Failure::protocol(
                "output work requires negotiated durable output",
            ));
        }
        let (owner, cancel, runtime) = {
            let mut live = state
                .live
                .lock_checked("processing state")
                .map_err(|poisoned| Failure::failed(poisoned.to_string()))?;
            if !live.active {
                return Err(Failure::closed());
            }
            if live.outstanding >= MAX_OPERATIONS {
                return Err(Failure::new(
                    abi::status::BUSY,
                    "processing operation capacity exceeded",
                ));
            }
            let owner = live.owner.clone().ok_or_else(Failure::closed)?;
            let runtime = live.runtime.clone().ok_or_else(Failure::closed)?;
            live.outstanding += 1;
            (owner, live.cancel.clone(), runtime)
        };
        // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the
        // ABI pairs every retain with one release.
        unsafe { Arc::increment_strong_count(context.cast::<State>()) };
        // SAFETY: the pointer came from `Arc::into_raw` on this side, and the ABI releases it
        // exactly once.
        let guard = OperationGuard(unsafe { Arc::from_raw(context.cast::<State>()) });
        let progress_call = state.progress_call().map_err(Failure::from)?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            work.retain
                .context("plugin callback table lacks an entry it was validated to have")?(
                work.context,
            )
        };
        let work = Work(work, kind);
        let execution_scope = drasi_lib::observability::ExecutionScope::capture();
        let observer = drasi_lib::observability::QueryTransactionScope::current()
            .and_then(|scope| scope.observer());
        let (start, started) = tokio::sync::oneshot::channel();
        let task = OperationTask(runtime.spawn(execution_scope.scope(async move {
            // Release this task's owner reference before announcing settled work.
            let (_guard, owner) = (guard, owner);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Failure::cancelled()),
                result = started => {
                    if result.is_err() {
                        return Err(Failure::cancelled());
                    }
                },
            }
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(Failure::cancelled()),
                result = drive(&owner, &work, &_guard.0.component, _guard.0.progress.as_ref(), _guard.0.output.as_ref(), _guard.0.scheduling.as_ref(), observer.as_ref()) => result.map_err(processing_failure),
            };
            if result.is_ok() {
                if let Some(call) = progress_call { call.complete(); }
            }
            result
        })));
        let operation = transport::export_operation(
            execution_scope.scope(async move {
                let _ = start.send(());
                task.result().await
            }),
            None,
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}
