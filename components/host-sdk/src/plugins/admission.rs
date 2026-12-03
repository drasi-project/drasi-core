// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Weak,
    },
};

use drasi_lib::graph::{BinaryEnvelopeCodec, PipeError, SourceAdmission};
use drasi_plugin_sdk::{
    __host::admission::{AdmissionError, AdmitRequest, ReceiptRequest, MAX_OUTSTANDING_REQUESTS},
    __host::transport::{self, Failure},
    abi, wire,
};

const REQUEST_LIMIT: usize = MAX_OUTSTANDING_REQUESTS;

struct State {
    active: AtomicBool,
    outstanding: AtomicUsize,
    admission: Weak<SourceAdmission>,
    codec: Arc<BinaryEnvelopeCodec>,
    contextual: bool,
    execution_scope: drasi_lib::observability::ExecutionScope,
}

pub(super) struct AdmissionBinding {
    state: Arc<State>,
}

impl AdmissionBinding {
    pub(super) fn new(admission: &Arc<SourceAdmission>, codec: Arc<BinaryEnvelopeCodec>) -> Self {
        Self {
            state: Arc::new(State {
                active: AtomicBool::new(true),
                outstanding: AtomicUsize::new(0),
                admission: Arc::downgrade(admission),
                codec,
                contextual: false,
                execution_scope: drasi_lib::observability::ExecutionScope::capture()
                    .with_context(drasi_lib::observability::ExecutionContext::default()),
            }),
        }
    }

    // INVARIANT: unpublished admission binding
    #[allow(clippy::expect_used)]
    pub(super) fn with_context_transport(mut self, contextual: bool) -> Self {
        Arc::get_mut(&mut self.state)
            .expect("unpublished admission binding")
            .contextual = contextual;
        self
    }

    pub(super) fn table(&self) -> abi::services::SourceAdmission {
        abi::services::SourceAdmission {
            header: abi::Header::new::<abi::services::SourceAdmission>(),
            context: Arc::as_ptr(&self.state) as *mut c_void,
            retain: Some(retain),
            release: Some(release),
            request: Some(request),
            report_failure: Some(report_failure),
            describe: Some(describe),
        }
    }
}

impl Drop for AdmissionBinding {
    fn drop(&mut self) {
        self.state.active.store(false, Ordering::Release);
    }
}

struct RequestGuard(Arc<State>);
impl Drop for RequestGuard {
    fn drop(&mut self) {
        self.0.outstanding.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "C" fn retain(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe { Arc::increment_strong_count(context.cast::<State>()) });
}
unsafe extern "C" fn release(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe { Arc::decrement_strong_count(context.cast::<State>()) });
}

unsafe extern "C" fn describe(context: *mut c_void) -> abi::Reply {
    transport::reply_boundary(|| {
        if context.is_null() {
            return Err(Failure::protocol("null admission handle"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { &*context.cast::<State>() };
        if !state.active.load(Ordering::Acquire) {
            return Err(Failure::closed());
        }
        let admission = state.admission.upgrade().ok_or_else(Failure::closed)?;
        wire::encode(admission.identity()).map_err(Failure::from)
    })
}

unsafe extern "C" fn report_failure(
    context: *mut c_void,
    input: abi::BorrowedBytes,
) -> abi::Status {
    transport::status_boundary(|| {
        if context.is_null() {
            return Err(Failure::protocol("null admission handle"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { &*context.cast::<State>() };
        if !state.active.load(Ordering::Acquire) {
            return Err(Failure::closed());
        }
        let admission = state.admission.upgrade().ok_or_else(Failure::closed)?;
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let reason = std::str::from_utf8(unsafe { transport::borrowed_bytes(input, 4096)? })
            .map_err(|error| Failure::protocol(error.to_string()))?;
        admission
            .report_failure(reason)
            .map_err(|error| match error {
                PipeError::Closed => Failure::closed(),
                error => Failure::failed(error.to_string()),
            })
    })
}

unsafe extern "C" fn request(
    context: *mut c_void,
    code: u32,
    input: abi::BorrowedBytes,
    out: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        if context.is_null() || out.is_null() {
            return Err(Failure::protocol("null admission handle or output"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { &*context.cast::<State>() };
        if !state.active.load(Ordering::Acquire) {
            return Err(Failure::closed());
        }
        let supported = (abi::services::admission::REGISTER..=abi::services::admission::ADMIT)
            .contains(&code)
            || (state.contextual && code == abi::telemetry::ADMIT);
        if !supported {
            return Err(Failure::new(
                abi::status::UNSUPPORTED,
                "unknown admission request",
            ));
        }
        state
            .outstanding
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < REQUEST_LIMIT).then_some(count + 1)
            })
            .map_err(|_| Failure::new(abi::status::BUSY, "admission operation limit reached"))?;
        // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the
        // ABI pairs every retain with one release.
        unsafe { Arc::increment_strong_count(context.cast::<State>()) };
        // SAFETY: the pointer came from `Arc::into_raw` on this side, and the ABI releases it
        // exactly once.
        let guard = RequestGuard(unsafe { Arc::from_raw(context.cast::<State>()) });
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let input = unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? }.to_vec();
        let operation = transport::export_operation(
            async move {
                if !guard.0.active.load(Ordering::Acquire) {
                    return Err(Failure::closed());
                }
                let admission = guard.0.admission.upgrade().ok_or_else(Failure::closed)?;
                // Only mailbox operations are polled here. Storage stays on the host
                // graph's runtime, never under the calling plugin's Tokio context.
                guard
                    .0
                    .execution_scope
                    .scope(apply(&admission, &guard.0.codec, code, &input))
                    .await
            },
            None,
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

fn response<T: serde::Serialize>(result: Result<T, PipeError>) -> Result<Vec<u8>, Failure> {
    wire::encode(&result.map_err(AdmissionError::from)).map_err(Failure::from)
}

async fn apply(
    admission: &SourceAdmission,
    codec: &BinaryEnvelopeCodec,
    code: u32,
    input: &[u8],
) -> Result<Vec<u8>, Failure> {
    use abi::services::admission::*;
    match code {
        abi::telemetry::ADMIT => {
            let frame = drasi_plugin_sdk::__host::telemetry_transport::decode_request(input)?;
            let request: AdmitRequest<'_> = wire::decode(&frame.payload)?;
            let message = drasi_lib::graph::EnvelopeMessage::new(
                codec
                    .decode(&request.envelope)
                    .map_err(anyhow::Error::from)?,
                frame.contexts.input(0, 1)?,
            );
            let scope = drasi_lib::observability::ExecutionScope::capture()
                .with_context(frame.contexts.operation);
            let session = &request.session;
            let state = request.state;
            response(
                scope
                    .scope(async {
                        if request.wait {
                            // Same back-pressure as the context-free path below.
                            admission.wait_active().await?;
                            admission
                                .admit_message_wait_with_state(
                                    session,
                                    request.sequence,
                                    &message,
                                    state,
                                )
                                .await
                        } else {
                            admission
                                .admit_message_with_state(
                                    session,
                                    request.sequence,
                                    &message,
                                    state,
                                )
                                .await
                        }
                    })
                    .await,
            )
        }
        REGISTER => response(admission.register_producer(wire::decode(input)?).await),
        RETIRE => response(admission.retire_producer(&wire::decode(input)?).await),
        STATUS => response(admission.producer_status(&wire::decode(input)?).await),
        RECEIPT => {
            let request: ReceiptRequest = wire::decode(input)?;
            response(
                admission
                    .admission_receipt(&request.session, request.sequence)
                    .await,
            )
        }
        ADMIT => {
            let request: AdmitRequest<'_> = wire::decode(input)?;
            let envelope = codec
                .decode(&request.envelope)
                .map_err(anyhow::Error::from)?;
            let session = &request.session;
            let message = drasi_lib::graph::EnvelopeMessage::new(
                envelope,
                drasi_lib::observability::ExecutionContext::current(),
            );
            response(if request.wait {
                // Back-pressure: wait for the bound mailbox, then for mailbox and
                // journal capacity. Both waits are side-effect free until submission.
                match admission.wait_active().await {
                    Ok(()) => {
                        admission
                            .admit_message_wait_with_state(
                                session,
                                request.sequence,
                                &message,
                                request.state,
                            )
                            .await
                    }
                    Err(error) => Err(error),
                }
            } else {
                admission
                    .admit_message_with_state(session, request.sequence, &message, request.state)
                    .await
            })
        }
        _ => Err(Failure::protocol("unknown admission request")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_lib::graph::GraphChangeCodec;
    use drasi_plugin_sdk::__host::transport::{take_status, OperationFuture};

    #[test]
    fn unpolled_requests_are_bounded_and_cancellation_releases_capacity() {
        let binding = AdmissionBinding {
            state: Arc::new(State {
                active: AtomicBool::new(true),
                outstanding: AtomicUsize::new(0),
                admission: Weak::new(),
                codec: Arc::new(wire::codec(&[GraphChangeCodec::schema()]).unwrap()),
                contextual: false,
                execution_scope: drasi_lib::observability::ExecutionScope::new(
                    drasi_lib::observability::ExecutionContext::default(),
                ),
            }),
        };
        let table = binding.table();
        let mut operations = Vec::new();
        for _ in 0..REQUEST_LIMIT {
            let mut operation = abi::OperationHandle::null();
            unsafe {
                take_status(table.request.unwrap()(
                    table.context,
                    abi::services::admission::STATUS,
                    abi::BorrowedBytes::empty(),
                    &mut operation,
                ))
                .unwrap();
                operations.push(OperationFuture::new(operation).unwrap());
            }
        }
        assert_eq!(
            binding.state.outstanding.load(Ordering::Acquire),
            REQUEST_LIMIT
        );
        let mut rejected = abi::OperationHandle::null();
        let error = unsafe {
            take_status(table.request.unwrap()(
                table.context,
                abi::services::admission::STATUS,
                abi::BorrowedBytes::empty(),
                &mut rejected,
            ))
        }
        .unwrap_err();
        assert_eq!(error.code, abi::status::BUSY);
        assert!(rejected.state.is_null());
        drop(operations);
        assert_eq!(binding.state.outstanding.load(Ordering::Acquire), 0);
        unsafe { table.retain.unwrap()(table.context) };
        drop(binding);
        let error = unsafe {
            take_status(table.request.unwrap()(
                table.context,
                abi::services::admission::STATUS,
                abi::BorrowedBytes::empty(),
                &mut rejected,
            ))
        }
        .unwrap_err();
        assert_eq!(error.code, abi::status::CLOSED);
        unsafe { table.release.unwrap()(table.context) };
    }
}
