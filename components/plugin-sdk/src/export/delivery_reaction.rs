// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The delivery reaction extension: inspection, batches and operations.

use super::*;

pub(super) unsafe extern "C" fn inspect_delivery_reaction(raw: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(raw)? };
        wire::encode(
            &crate::component::delivery_reaction::FactoryDeliveryReaction {
                mode: instance.delivery_reaction.as_ref().map(|state| state.mode),
            },
        )
        .map_err(Failure::from)
    })
}
pub(super) unsafe extern "C" fn end_delivery_reaction_batch(
    raw: *mut c_void,
    generation: u64,
) -> Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(raw)? };
        instance
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                Failure::new(
                    abi::status::BUSY,
                    "delivery-reaction operation still active",
                )
            })?;
        let _guard = BusyGuard(instance.clone());
        instance
            .delivery_reaction
            .as_ref()
            .ok_or_else(|| Failure::protocol("delivery-reaction service not bound"))?
            .end_batch(generation)
            .map_err(Failure::from)
    })
}
pub(super) unsafe extern "C" fn begin_delivery_reaction(
    raw: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
) -> Status {
    // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's `#
    // Safety` contract is this callback's own.
    unsafe { begin_delivery_reaction_operation(raw, code, input, transaction, out, None) }
}

pub(super) unsafe extern "C" fn begin_delivery_reaction_context(
    raw: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
) -> Status {
    transport::status_boundary(|| {
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let request = crate::transport::telemetry::decode_request(unsafe {
            transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)?
        })
        .map_err(|error| Failure::protocol(error.to_string()))?;
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        unsafe {
            transport::take_status(begin_delivery_reaction_operation(
                raw,
                code,
                BorrowedBytes::new(&request.payload),
                transaction,
                out,
                Some(request.contexts),
            ))
        }
    })
}

pub(super) unsafe fn begin_delivery_reaction_operation(
    raw: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
    contexts: Option<crate::transport::telemetry::OperationContexts>,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let instance = unsafe { state_ref::<Arc<Instance>>(raw)? }.clone();
        let scope = contexts
            .as_ref()
            .map(|contexts| {
                instance
                    .execution_scope
                    .with_context(contexts.operation.clone())
            })
            .or_else(|| Some(instance.execution_scope.with_context(Default::default())));
        if let Some(contexts) = &contexts {
            contexts
                .require_inputs(usize::from(code == abi::delivery_reaction::BEGIN_BATCH))
                .map_err(Failure::from)?;
        }
        let contextual = contexts.is_some();
        if instance.damaged.is_damaged() {
            return Err(Failure::panicked());
        }
        let state = instance
            .delivery_reaction
            .as_ref()
            .ok_or_else(|| Failure::protocol("delivery-reaction service not bound"))?;
        instance.administration.check_processing()?;
        if !instance.running.load(Ordering::Acquire)
            || !(abi::delivery_reaction::BEGIN_BATCH..=abi::delivery_reaction::HANDLE)
                .contains(&code)
            || (!transaction.is_null()
                && (code != abi::delivery_reaction::HANDLE
                    || state.mode != crate::DeliveryReactionMode::Transactional))
            || (code == abi::delivery_reaction::HANDLE
                && state.mode == crate::DeliveryReactionMode::Transactional
                && transaction.is_null())
        {
            return Err(Failure::protocol(
                "invalid delivery-reaction operation or transaction",
            ));
        }
        let limit = if code == abi::delivery_reaction::BEGIN_BATCH {
            abi::MAX_MESSAGE_BYTES
        } else {
            abi::delivery_reaction::MAX_CONTROL_BYTES
        };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let input = unsafe { transport::borrowed_bytes(input, limit)? }.to_vec();
        let transaction = if transaction.is_null() {
            None
        } else {
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            Some(unsafe { RetainedTransaction::new(transaction)? })
        };
        instance
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                Failure::new(
                    abi::status::BUSY,
                    "delivery-reaction operation already active",
                )
            })?;
        let guard = BusyGuard(instance.clone());
        let runtime = instance.factory_state.plugin.io.runtime()?;
        let damaged = instance.damaged.clone();
        let operation = crate::transport::telemetry::export_operation(
            async move {
                let _guard = guard;
                let state = instance
                    .delivery_reaction
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("component is not a delivery reaction"))?;
                state.check_ready()?;
                instance.administration.check_processing()?;
                if !instance.running.load(Ordering::Acquire) {
                    return Err(Failure::closed());
                }
                let payload = state
                    .run(async {
                        if code == abi::delivery_reaction::BEGIN_BATCH {
                            let guarantee = match &*instance.component.lock().await {
                                Component::DeliveryReaction(handler) => {
                                    handler.delivery_guarantee()
                                }
                                _ => drasi_contracts::DeliveryGuarantee::ExactlyOnce,
                            };
                            return state
                                .begin_batch(
                                    &input,
                                    &instance.codec,
                                    &instance.metadata.descriptor,
                                    guarantee,
                                    crate::transport::telemetry::input_context(
                                        contexts.as_ref(),
                                        0,
                                        1,
                                    )?,
                                )
                                .map_err(Failure::from);
                        }
                        let context = transaction.as_ref().map(|transaction| {
                            HostTransactionContext::new(
                                instance.metadata.descriptor.id(),
                                transaction,
                                &instance.codec,
                            )
                        });
                        let mut component = instance.component.lock().await;
                        state.handle(&mut component, &input, context.as_ref()).await
                    })
                    .await?;
                crate::transport::telemetry::encode_reply(payload, &[], contextual)
                    .map_err(Failure::from)
            },
            Some(runtime),
            damaged,
            false,
            scope,
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}
