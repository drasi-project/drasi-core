// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Component operations: admission, timing and telemetry contexts, and guarded execution.

use super::*;

pub(super) struct BusyGuard(pub(super) Arc<Instance>);
impl Drop for BusyGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.damaged.quarantine();
        }
        self.0.busy.store(false, Ordering::Release);
    }
}

pub(super) unsafe extern "C" fn begin(
    state: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    out: *mut abi::OperationHandle,
) -> Status {
    // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's `#
    // Safety` contract is this callback's own.
    unsafe { begin_operation(state, code, input, transaction, out, None) }
}

pub(super) unsafe extern "C" fn supports_query_factory(
    state: *mut c_void,
    out: *mut u32,
) -> Status {
    transport::status_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let state = unsafe { state_ref::<FactoryState>(state)? };
        let factory = state
            .plugin
            .definition
            .factories
            .get(state.index)
            .ok_or_else(|| Failure::protocol("invalid query factory index"))?;
        let supported = factory.supports_query_instrumentation();
        let metadata = &state.plugin.definition.metadata.factories[state.index];
        if supported
            && (metadata.role != ComponentRole::ContinuousModel
                || metadata.semantic_kind() != ComponentSemanticKind::ContinuousQuery)
        {
            return Err(Failure::protocol(
                "query instrumentation requires a semantic Continuous Query",
            ));
        }
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, u32::from(supported)) }
    })
}

pub(super) unsafe extern "C" fn begin_timing(
    state: *mut c_void,
    code: u32,
    input: BorrowedBytes,
    transaction: *const abi::Transaction,
    host: *const abi::telemetry::HostTiming,
    out: *mut abi::OperationHandle,
) -> Status {
    transport::status_boundary(|| {
        let client =
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            unsafe { crate::transport::timing::Client::new(host) }.map_err(Failure::from)?;
        let request = crate::transport::timing::decode_request(
            // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
            // `borrowed_bytes` enforces the size bound.
            unsafe { transport::borrowed_bytes(input, abi::MAX_MESSAGE_BYTES)? },
            client.as_ref(),
        )
        .map_err(Failure::from)?;
        crate::telemetry::ExecutionScope::capture()
            .with_timing_transport(Some(client))
            // SAFETY: the arguments are the ones the ABI passed to this callback, so the
            // callee's `# Safety` contract is this callback's own.
            .in_scope(|| unsafe {
                transport::take_status(begin_operation(
                    state,
                    code,
                    BorrowedBytes::new(&request.payload),
                    transaction,
                    out,
                    Some(request.contexts),
                ))
            })
    })
}

pub(super) unsafe extern "C" fn begin_context(
    state: *mut c_void,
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
            transport::take_status(begin_operation(
                state,
                code,
                BorrowedBytes::new(&request.payload),
                transaction,
                out,
                Some(request.contexts),
            ))
        }
    })
}

pub(super) unsafe fn begin_operation(
    state: *mut c_void,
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
        let instance = unsafe { state_ref::<Arc<Instance>>(state)? }.clone();
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let input = unsafe { copy_input(input)? };
        if (code == abi::operation::TRANSACT) == transaction.is_null() {
            return Err(Failure::protocol(
                "transaction capability is required only for TRANSACT",
            ));
        }
        if code == abi::operation::APPLY {
            return Err(Failure::protocol(
                "APPLY is issued only through the management table",
            ));
        }
        let transaction = if transaction.is_null() {
            None
        } else {
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            Some(unsafe { RetainedTransaction::new(transaction)? })
        };
        let operation = start_contextual_operation(instance, code, input, transaction, contexts)?;
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

/// Lifecycle operations whose payload is a [`wire::LifecycleRequest`].
pub(super) fn is_lifecycle(code: u32) -> bool {
    use abi::operation::*;
    matches!(
        code,
        INITIALIZE | START | PAUSE | RESUME | STOP | DISPOSE | APPLY
    )
}

/// Shared by component `begin` and management `apply`: one busy slot, one
/// state machine, one fencing and quiescence path.
pub(super) fn start_operation(
    instance: Arc<Instance>,
    code: u32,
    input: Vec<u8>,
    transaction: Option<RetainedTransaction>,
) -> Result<abi::OperationHandle, Failure> {
    start_contextual_operation(instance, code, input, transaction, None)
}

/// [`start_operation`] carrying the execution contexts negotiated through the
/// telemetry table, if any.
pub(super) fn start_contextual_operation(
    instance: Arc<Instance>,
    code: u32,
    input: Vec<u8>,
    transaction: Option<RetainedTransaction>,
    contexts: Option<crate::transport::telemetry::OperationContexts>,
) -> Result<abi::OperationHandle, Failure> {
    let c = &instance.factory.capabilities;
    use abi::operation::*;
    if !matches!(
        code,
        TRANSFORM | HANDLE | SNAPSHOT | HANDLE_BATCH | DELIVERY_COMPLETED
    ) {
        if let Some(contexts) = &contexts {
            contexts.require_empty_inputs().map_err(Failure::from)?;
        }
    }
    let scope = match contexts.as_ref() {
        Some(contexts) => instance
            .execution_scope
            .with_context(contexts.operation.clone())
            .with_timing_transport(crate::telemetry::ExecutionScope::current_timing_transport()),
        None => instance.execution_scope.with_context(Default::default()),
    };
    let cleanup = matches!(code, STOP | DISPOSE);
    if !cleanup && instance.damaged.is_damaged() {
        return Err(Failure::panicked());
    }
    let allowed = match code {
        INITIALIZE | START | STOP | DISPOSE | PAUSE | RESUME | WORKER_FAILURE => true,
        NEXT => {
            instance.factory.role == drasi_contracts::ComponentRole::Source && !instance.admission
        }
        TRANSFORM | DELIVERY_COMPLETED => {
            instance.factory.role == drasi_contracts::ComponentRole::ContinuousModel
        }
        HANDLE => instance.factory.role == drasi_contracts::ComponentRole::Reaction,
        HANDLE_BATCH => instance.batching,
        RUN => instance.factory.role == drasi_contracts::ComponentRole::Service,
        CONTINUE => c.continuations,
        WAKE_WAIT | WAKE_PENDING | ON_WAKEUP => c.wakeups,
        SNAPSHOT | SNAPSHOT_COMPLETE => !c.snapshot_inputs.is_empty(),
        CONTROL => c.control,
        REREAD_CHECK => c.reread_check,
        TRANSACT => c.transactional,
        APPLY => c.management,
        BIND_INPUTS => c.input_binding_updates,
        BOOTSTRAP_INPUT | BOOTSTRAP_COMPLETE => c.provider_bootstrap().is_some(),
        BOOTSTRAP_STATUS => c.durable_bootstrap.is_some() || c.bootstrap_optional,
        BOOTSTRAP_RESET | BOOTSTRAP_REBUILD => c.durable_bootstrap.is_some(),
        DELIVERY_RESUME => c.durable_output,
        _ => false,
    };
    if !allowed {
        return Err(Failure::new(
            abi::status::UNSUPPORTED,
            "unsupported component operation",
        ));
    }
    let context = if is_lifecycle(code) {
        let mut context: wire::LifecycleRequest = wire::decode(&input)
            .map_err(|error| Failure::undecodable("invalid lifecycle context", &error))?;
        if let Some(update) = context.update.as_mut() {
            update::validate_apply(&instance, update).map_err(Failure::from)?;
        }
        Some(context)
    } else {
        None
    };
    let guard = if matches!(
        code,
        CONTROL | REREAD_CHECK | WAKE_WAIT | WAKE_PENDING | WORKER_FAILURE
    ) {
        None
    } else {
        instance
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                Failure::new(
                    abi::status::BUSY,
                    "data/lifecycle operation is already active",
                )
            })?;
        Some(BusyGuard(instance.clone()))
    };
    let runtime = instance.factory_state.plugin.io.runtime()?;
    let acknowledged = instance
        .administration
        .prepare(&instance, code, context.as_ref())?;
    let independent = if matches!(
        code,
        CONTROL | REREAD_CHECK | WAKE_WAIT | WAKE_PENDING | WORKER_FAILURE
    ) {
        Some(
            instance
                .administration
                .claim_independent(instance.damaged.clone())?,
        )
    } else {
        None
    };
    if !acknowledged && matches!(code, INITIALIZE | START | STOP | PAUSE | APPLY | DISPOSE) {
        let permanent = code == DISPOSE;
        if code != START {
            instance.administration.fence_independent(permanent)?;
        }
        if let Some(schema) = &instance.source_schema {
            schema.deactivate();
        }
        // A paused component keeps its committed output, so its snapshot and
        // follow leases stay open across the pause; the graph keeps its read
        // epoch too.
        if let Some(reads) = instance.output_reads.as_ref().filter(|_| code != PAUSE) {
            if permanent {
                reads.retire();
            } else {
                reads.deactivate()?;
            }
        }
    }
    let damaged = instance.damaged.clone();
    let token = crate::lifecycle::CancellationToken::new();
    let call = Call {
        code,
        input,
        context,
        token: token.clone(),
        contexts,
    };
    let timing = crate::telemetry::ExecutionScope::current_timing_transport();
    // Select before boxing so ordinary operations retain no delivery-reaction future.
    // A worker-failure wait is cancelled at every processing boundary; it
    // touches no delivery, so it must not mark the delivery reaction interrupted.
    let operation = if instance.delivery_reaction.is_some() && code != WORKER_FAILURE {
        transport::export_cancellable_operation(
            scope.scope(async move {
                let _guard = guard;
                let subscriber = instance
                    .delivery_reaction
                    .as_ref()
                    .context("checked delivery reaction")?;
                subscriber
                    .run(execute_guarded(
                        instance.clone(),
                        call,
                        transaction,
                        acknowledged,
                        independent,
                    ))
                    .await
            }),
            Some(runtime),
            damaged,
            cleanup,
            token,
            timing,
        )
    } else {
        transport::export_cancellable_operation(
            scope.scope(async move {
                let _guard = guard;
                execute_guarded(instance, call, transaction, acknowledged, independent).await
            }),
            Some(runtime),
            damaged,
            cleanup,
            token,
            timing,
        )
    };
    Ok(operation)
}

/// One accepted component operation.
pub(super) struct Call {
    pub(super) code: u32,
    pub(super) input: Vec<u8>,
    pub(super) context: Option<wire::LifecycleRequest>,
    pub(super) token: crate::lifecycle::CancellationToken,
    /// Execution contexts negotiated through the telemetry table, if any.
    pub(super) contexts: Option<crate::transport::telemetry::OperationContexts>,
}

impl Call {
    // INVARIANT: lifecycle operation has a context
    #[allow(clippy::expect_used)]
    pub(super) fn scope(&self) -> crate::lifecycle::OperationScope {
        self.context
            .as_ref()
            .expect("lifecycle operation has a context")
            .scope(self.token.clone())
    }
}

/// Waits until independent calls, schema reads and output reads drain.
pub(super) async fn quiesce(instance: &Instance) -> anyhow::Result<()> {
    instance.administration.wait_for_independent_calls().await?;
    if let Some(schema) = &instance.source_schema {
        schema.wait_quiescent().await?;
    }
    if let Some(reads) = &instance.output_reads {
        reads.wait_quiescent().await?;
    }
    Ok(())
}

/// Cancels the hook token when the host's deadline passes; hooks finish
/// cooperatively and the host still owns the hard timeout.
pub(super) fn deadline_watch(
    scope: &crate::lifecycle::OperationScope,
) -> Option<tokio::task::JoinHandle<()>> {
    let deadline = scope.deadline()?;
    let token = scope.cancellation().clone();
    Some(tokio::spawn(async move {
        tokio::time::sleep_until(deadline).await;
        token.cancel();
    }))
}

/// Runs a lifecycle hook with its deadline watcher.
pub(super) async fn run_hook<T>(
    scope: &crate::lifecycle::OperationScope,
    hook: impl std::future::Future<Output = crate::lifecycle::LifecycleResult<T>>,
) -> anyhow::Result<T> {
    let watch = deadline_watch(scope);
    let result = hook.await;
    if let Some(watch) = watch {
        watch.abort();
    }
    result.map_err(anyhow::Error::from)
}

pub(super) async fn execute_guarded(
    instance: Arc<Instance>,
    call: Call,
    transaction: Option<RetainedTransaction>,
    acknowledged: bool,
    independent: Option<IndependentGuard>,
) -> Result<Vec<u8>, Failure> {
    let work = async {
        execute(instance, call, transaction, acknowledged)
            .await
            .map_err(Failure::from)
    };
    match independent {
        Some(guard) => guard.run(work).await,
        None => work.await,
    }
}

pub(super) async fn execute(
    instance: Arc<Instance>,
    call: Call,
    transaction: Option<RetainedTransaction>,
    acknowledged: bool,
) -> anyhow::Result<Vec<u8>> {
    let contextual = call.contexts.is_some();
    let mut output_contexts = Vec::new();
    let payload = execute_payload(
        instance,
        call,
        transaction,
        &mut output_contexts,
        acknowledged,
    )
    .await?;
    crate::transport::telemetry::encode_reply(payload, &output_contexts, contextual)
}
