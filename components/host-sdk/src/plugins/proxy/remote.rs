// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The loaded component's vtable, handle and tracked operations.

use super::*;

pub(in crate::plugins) struct RemoteComponent {
    pub(super) raw: abi::ComponentHandle,
    pub(super) _plugin: Arc<PluginOwner>,
    pub(super) control: Mutex<ControlBinding>,
    pub(super) stopping: AtomicBool,
    pub(super) telemetry: Option<abi::telemetry::PluginTelemetry>,
    pub(super) context_enabled: bool,
    pub(super) timing: std::sync::OnceLock<Option<abi::telemetry::PluginTelemetry>>,
    pub(super) timing_gap_reported: AtomicBool,
    pub(super) timing_resolver: Mutex<Option<Arc<crate::plugins::telemetry::timing::HostBridge>>>,
    pub(super) has_timing_resolver: AtomicBool,
    pub(super) retiring: AtomicBool,
    pub(super) operations: Mutex<Vec<TrackedOperation>>,
}
pub(super) struct TrackedOperation {
    pub(super) code: u32,
    pub(super) cancellation: OperationCancellation,
}
// SAFETY: the plugin handle and telemetry tables are only passed to the plugin's callbacks,
// which the ABI requires to be thread-safe; the other fields are thread-safe.
unsafe impl Send for RemoteComponent {}
// SAFETY: as for `Send` above.
unsafe impl Sync for RemoteComponent {}
impl RemoteComponent {
    pub(in crate::plugins) fn state(&self) -> *mut std::ffi::c_void {
        self.raw.state
    }
    pub(super) unsafe fn new(
        raw: abi::ComponentHandle,
        plugin: Arc<PluginOwner>,
        telemetry: Option<abi::telemetry::PluginTelemetry>,
        context_enabled: bool,
    ) -> anyhow::Result<Self> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(raw.vtable)? };
        anyhow::ensure!(
            !raw.state.is_null()
                && table.release.is_some()
                && table.inspect.is_some()
                && table.configuration.is_some()
                && table.bind_control.is_some()
                && table.begin.is_some(),
            "incomplete component table"
        );
        Ok(Self {
            raw,
            _plugin: plugin,
            control: Mutex::new(ControlBinding::default()),
            stopping: AtomicBool::new(false),
            telemetry,
            context_enabled,
            timing: Default::default(),
            timing_gap_reported: AtomicBool::new(false),
            timing_resolver: Mutex::new(None),
            has_timing_resolver: AtomicBool::new(false),
            retiring: AtomicBool::new(false),
            operations: Mutex::new(Vec::new()),
        })
    }
    pub(super) fn table(&self) -> &abi::ComponentVtable {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { &*self.raw.vtable }
    }
    pub(super) fn inspect(&self) -> anyhow::Result<InstanceMetadata> {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let bytes = unsafe {
            take_reply(self.table().inspect.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(self.raw.state))
            .map_err(operation_failure)?
        };
        Ok(serde_json::from_slice(&bytes)?)
    }
    pub(super) fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let bytes = unsafe {
            take_reply(self.table().configuration.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(self.raw.state))
            .map_err(operation_failure)?
        };
        Ok(serde_json::from_slice(&bytes)?)
    }
    pub(in crate::plugins) fn bind(
        &self,
        control: &abi::Control,
    ) -> std::result::Result<(), Failure> {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe {
            take_status(self.table().bind_control.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(self.raw.state, control))
        }
    }
    pub(in crate::plugins) fn begin(
        &self,
        code: u32,
        input: &[u8],
        transaction: Option<&abi::Transaction>,
    ) -> anyhow::Result<PluginOperation> {
        self.begin_inputs(code, input, &[], transaction)
    }

    pub(in crate::plugins) fn begin_inputs(
        &self,
        code: u32,
        input: &[u8],
        contexts: &[ExecutionContext],
        transaction: Option<&abi::Transaction>,
    ) -> anyhow::Result<PluginOperation> {
        self.ensure_open(code)?;
        let operation = self.begin_contextual(
            code,
            input,
            contexts,
            transaction,
            self.table()
                .begin
                .context("plugin callback table lacks an entry it was validated to have")?,
            self.telemetry.and_then(|extension| extension.begin),
            true,
        )?;
        self.track(code, &operation.operation);
        Ok(operation)
    }

    pub(in crate::plugins) fn begin_delivery_reaction(
        &self,
        extension: abi::delivery_reaction::PluginDeliveryReaction,
        code: u32,
        input: &[u8],
        contexts: &[ExecutionContext],
        transaction: Option<&abi::Transaction>,
    ) -> anyhow::Result<PluginOperation> {
        if self.retiring.load(Ordering::Acquire) || self.stopping.load(Ordering::Acquire) {
            return Err(operation_failure(Failure::closed()));
        }
        self.begin_contextual(
            code,
            input,
            contexts,
            transaction,
            extension
                .begin
                .context("plugin callback table lacks an entry it was validated to have")?,
            self.telemetry
                .and_then(|extension| extension.begin_delivery_reaction),
            false,
        )
    }

    /// Begin an operation through any table of this binary; the operation is
    /// tracked like an ordinary component operation.
    pub(super) fn begin_with(
        &self,
        code: u32,
        input: &[u8],
        begin: impl FnOnce(
            *mut std::ffi::c_void,
            abi::BorrowedBytes,
            *mut abi::OperationHandle,
        ) -> abi::Status,
    ) -> anyhow::Result<OperationFuture> {
        self.ensure_open(code)?;
        anyhow::ensure!(
            input.len() <= abi::MAX_MESSAGE_BYTES,
            "operation input exceeds size limit"
        );
        let mut operation = abi::OperationHandle::null();
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe {
            take_status(begin(
                self.raw.state,
                abi::BorrowedBytes::new(input),
                &mut operation,
            ))
            .map_err(operation_failure)?;
            let operation = OperationFuture::new(operation).map_err(operation_failure)?;
            self.track(code, &operation);
            Ok(operation)
        }
    }

    pub(super) fn ensure_open(&self, code: u32) -> anyhow::Result<()> {
        if self.retiring.load(Ordering::Acquire) && code != abi::operation::DISPOSE
            || code != abi::operation::STOP && self.stopping.load(Ordering::Acquire)
        {
            return Err(operation_failure(Failure::closed()));
        }
        Ok(())
    }

    /// Begin through a base table entry, or its separately negotiated
    /// execution-context telemetry entry when a context must cross the boundary.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin_contextual(
        &self,
        code: u32,
        input: &[u8],
        contexts: &[ExecutionContext],
        transaction: Option<&abi::Transaction>,
        base: abi::telemetry::Begin,
        extension: Option<abi::telemetry::Begin>,
        timing_allowed: bool,
    ) -> anyhow::Result<PluginOperation> {
        anyhow::ensure!(
            input.len() <= abi::MAX_MESSAGE_BYTES,
            "operation input exceeds size limit"
        );
        let current = ExecutionContext::current();
        let has_timing = current.handled_branch().is_some()
            || contexts
                .iter()
                .any(|context| context.handled_branch().is_some());
        let timing_extension = self.timing.get().copied().flatten();
        let fresh_timing = if timing_allowed && has_timing && timing_extension.is_some() {
            crate::plugins::telemetry::timing::HostBridge::new(
                std::iter::once(current.clone()).chain(contexts.iter().cloned()),
            )
        } else {
            None
        };
        let timing = if has_timing || self.has_timing_resolver.load(Ordering::Acquire) {
            let mut resolver = self.timing_resolver.lock_checked("timing resolver")?;
            if let Some(fresh) = fresh_timing {
                *resolver = Some(fresh);
                self.has_timing_resolver.store(true, Ordering::Release);
            }
            if timing_allowed {
                resolver.clone()
            } else {
                None
            }
        } else {
            None
        };
        if let (Some(timing), Some(extension)) = (&timing, timing_extension) {
            let encoded = drasi_plugin_sdk::__host::timing_transport::encode_request(
                &current, contexts, input,
            )?;
            let table = timing.table();
            let mut operation = abi::OperationHandle::null();
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            unsafe {
                take_status(extension.begin_timing.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(
                    self.raw.state,
                    code,
                    abi::BorrowedBytes::new(&encoded),
                    transaction.map_or(std::ptr::null(), |value| value),
                    &table,
                    &mut operation,
                ))
                .map_err(operation_failure)?;
            }
            return Ok(PluginOperation {
                // SAFETY: a successful request returned this operation handle, and this side
                // owns it.
                operation: unsafe { OperationFuture::new(operation) }.map_err(operation_failure)?,
                contextual: true,
                timing: Some(timing.clone()),
                timing_gap: false,
            });
        }
        if has_timing && !self.timing_gap_reported.swap(true, Ordering::AcqRel) {
            log::warn!("Component lacks a valid timing transport for this operation; propagation coverage is unavailable (terminal host handling remains observable)");
        }
        let current = current.without_handled_branch();
        let stripped = has_timing.then(|| {
            contexts
                .iter()
                .cloned()
                .map(ExecutionContext::without_handled_branch)
                .collect::<Vec<_>>()
        });
        let contexts = stripped.as_deref().unwrap_or(contexts);
        // A source can discover an upstream parent while next() is running,
        // even when its host caller has no context or local tracing adapter.
        let requested = self.context_enabled
            || (code == abi::operation::NEXT && extension.is_some())
            || !current.is_empty()
            || contexts.iter().any(|context| !context.is_empty());
        anyhow::ensure!(
            !requested || extension.is_some(),
            "execution context transport is unsupported"
        );
        let encoded = requested
            .then(|| telemetry_transport::encode_request(&current, contexts, input))
            .transpose()?;
        let callback = if requested {
            extension.context("plugin callback table lacks an entry it was validated to have")?
        } else {
            base
        };
        let mut operation = abi::OperationHandle::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status(callback(
                self.raw.state,
                code,
                abi::BorrowedBytes::new(encoded.as_deref().unwrap_or(input)),
                transaction.map_or(std::ptr::null(), |value| value),
                &mut operation,
            ))
            .map_err(operation_failure)?;
            Ok(PluginOperation {
                operation: OperationFuture::new(operation).map_err(operation_failure)?,
                contextual: requested,
                timing: None,
                timing_gap: has_timing,
            })
        }
    }

    pub(super) fn track(&self, code: u32, operation: &OperationFuture) {
        let mut operations = self.operations.lock_recover();
        operations.retain(|operation| operation.cancellation.is_active());
        operations.push(TrackedOperation {
            code,
            cancellation: operation.cancellation(),
        });
    }

    pub(super) fn cancel_operations(&self) {
        self.cancel_operations_except(None);
    }

    pub(super) fn cancel_operations_except(&self, preserved: Option<u32>) {
        let mut tracked = self.operations.lock_recover();
        let operations = std::mem::take(&mut *tracked);
        let mut cancelled = Vec::new();
        for operation in operations {
            if preserved == Some(operation.code) && operation.cancellation.is_active() {
                tracked.push(operation);
            } else {
                cancelled.push(operation);
            }
        }
        drop(tracked);
        for operation in cancelled {
            let _ = operation.cancellation.cancel();
        }
    }
    pub(in crate::plugins) async fn call(
        &self,
        code: u32,
        input: &[u8],
    ) -> anyhow::Result<PluginReply> {
        self.begin(code, input, None)?
            .await
            .map_err(operation_failure)
    }
    pub(super) async fn call_inputs(
        &self,
        code: u32,
        input: &[u8],
        contexts: &[ExecutionContext],
    ) -> anyhow::Result<PluginReply> {
        self.begin_inputs(code, input, contexts, None)?
            .await
            .map_err(operation_failure)
    }
    /// A unit lifecycle operation whose retryable failure is classified for
    /// the graph's lifecycle policy.
    /// Runs a forward transition (Initialize, Start, Pause, Resume). An
    /// already cancelled scope never reaches native code; cancellation while
    /// in flight drops the operation, which cancels it natively.
    pub(super) async fn lifecycle(
        &self,
        code: u32,
        request: &LifecycleRequest,
        cancellation: &CancellationToken,
    ) -> anyhow::Result<()> {
        if cancellation.is_cancelled() {
            return Err(LifecycleError::cancelled().into());
        }
        let operation = self.begin(code, &wire::encode(request)?, None)?;
        // Not `OperationScope::run` or DrasiLib's `StartupCancellation::run`:
        // a reply that is already complete wins the tie with cancellation,
        // because the plugin has applied the transition and the graph must
        // see it. The graph enforces the deadline around this call.
        let reply = tokio::select! {
            biased;
            reply = operation => reply.map_err(lifecycle_failure)?,
            () = cancellation.cancelled() => return Err(LifecycleError::cancelled().into()),
        };
        reply.check_contexts(0)?;
        anyhow::ensure!(reply.is_empty(), "unit operation returned unexpected data");
        Ok(())
    }
    pub(in crate::plugins) async fn unit(&self, code: u32, input: &[u8]) -> anyhow::Result<()> {
        let reply = self.call(code, input).await?;
        reply.check_contexts(0)?;
        anyhow::ensure!(reply.is_empty(), "unit operation returned unexpected data");
        Ok(())
    }
    pub(super) async fn unit_inputs(
        &self,
        code: u32,
        input: &[u8],
        contexts: &[ExecutionContext],
    ) -> anyhow::Result<()> {
        let reply = self.call_inputs(code, input, contexts).await?;
        reply.check_contexts(0)?;
        anyhow::ensure!(reply.is_empty(), "unit operation returned unexpected data");
        Ok(())
    }
    pub(super) fn revoke_control(&self) {
        self.control.lock_recover().revoke();
    }
}
impl Drop for RemoteComponent {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        self.cancel_operations();
        self.revoke_control();
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { self.table().release.expect("validated")(self.raw.state) };
    }
}
