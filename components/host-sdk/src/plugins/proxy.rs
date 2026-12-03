// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context as _;
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_contracts::ClassifiedError;
use drasi_lib::graph::*;
use drasi_plugin_abi as abi;
use drasi_plugin_sdk::{
    __host::metadata::FactoryMetadata,
    __host::transport::{
        checked_table, take_reply, take_status, Failure, OperationCancellation, OperationFuture,
        ReceivedBytes,
    },
    wire::{self, InstanceMetadata, LifecycleRequest},
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use super::library::PluginOwner;
use control::ControlBinding;
use drasi_plugin_sdk::__host::telemetry_transport;
use std::{
    future::Future,
    ops::Deref,
    pin::Pin,
    task::{Context, Poll},
};

enum ReplyPayload {
    Base(ReceivedBytes),
    Contextual(Vec<u8>),
}

pub(super) struct PluginReply {
    payload: ReplyPayload,
    contexts: Option<Vec<ExecutionContext>>,
    timing_unavailable: bool,
}

impl std::fmt::Debug for PluginReply {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginReply")
            .field("payload_bytes", &self.len())
            .field("contexts", &self.contexts.as_ref().map(Vec::len))
            .finish()
    }
}

impl PluginReply {
    fn decode(
        bytes: ReceivedBytes,
        contextual: bool,
        timing: Option<&super::telemetry::timing::HostBridge>,
        timing_gap: bool,
    ) -> std::result::Result<Self, Failure> {
        if contextual {
            let decoded = match timing {
                Some(timing) => {
                    drasi_plugin_sdk::__host::timing_transport::decode_reply(&bytes, timing)
                }
                None => telemetry_transport::decode_reply(&bytes),
            }
            .map_err(|error| Failure::protocol(error.to_string()))?;
            let outputs = decoded
                .outputs
                .into_iter()
                .map(|context| {
                    if (timing_gap || timing.is_some()) && context.handled_branch().is_none() {
                        context.with_handled_branch(
                            drasi_lib::observability::HandledBranchContext::Unavailable(
                                drasi_lib::observability::HandledBranchUnavailable::Unsupported,
                            ),
                        )
                    } else {
                        context
                    }
                })
                .collect();
            Ok(Self {
                payload: ReplyPayload::Contextual(decoded.payload),
                contexts: Some(outputs),
                timing_unavailable: false,
            })
        } else {
            Ok(Self {
                payload: ReplyPayload::Base(bytes),
                contexts: None,
                timing_unavailable: timing_gap,
            })
        }
    }

    fn check_contexts(&self, count: usize) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.contexts
                .as_ref()
                .is_none_or(|contexts| contexts.len() == count),
            "output context count mismatch"
        );
        Ok(())
    }

    fn context(&self, index: usize, count: usize) -> anyhow::Result<ExecutionContext> {
        self.check_contexts(count)?;
        match &self.contexts {
            Some(contexts) => contexts
                .get(index)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("output context index out of range")),
            None => Ok(if self.timing_unavailable {
                ExecutionContext::default().with_handled_branch(
                    drasi_lib::observability::HandledBranchContext::Unavailable(
                        drasi_lib::observability::HandledBranchUnavailable::Unsupported,
                    ),
                )
            } else {
                ExecutionContext::default()
            }),
        }
    }
}

impl Deref for PluginReply {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match &self.payload {
            ReplyPayload::Base(bytes) => bytes,
            ReplyPayload::Contextual(bytes) => bytes,
        }
    }
}

pub(super) struct PluginOperation {
    operation: OperationFuture,
    contextual: bool,
    timing: Option<Arc<super::telemetry::timing::HostBridge>>,
    timing_gap: bool,
}

impl Future for PluginOperation {
    type Output = std::result::Result<PluginReply, Failure>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let contextual = self.contextual;
        let timing = self.timing.clone();
        let gap = self.timing_gap;
        Pin::new(&mut self.operation).poll(cx).map(|result| {
            result.and_then(|bytes| PluginReply::decode(bytes, contextual, timing.as_deref(), gap))
        })
    }
}

pub(crate) mod control;
pub(crate) mod delivery_reaction;
pub(crate) mod transaction;
mod updates;

pub(super) fn plugin_failure_disposition(error: &Failure) -> FailureDisposition {
    if error.code == abi::status::FAILED && error.retryable {
        FailureDisposition::Retryable
    } else {
        FailureDisposition::Terminal
    }
}

fn operation_failure(error: Failure) -> anyhow::Error {
    ComponentOperationError::new(
        plugin_failure_disposition(&error),
        plugin_operation_cause(error),
    )
    .into()
}

/// The [`FailureKind`] of a plugin failure. The status code decides
/// cancelled and unsupported; a failed status keeps the plugin's kind when
/// it agrees with the retryable flag, and is otherwise transient when
/// retryable. Other statuses (panicked, protocol, closed) are unclassified.
pub(super) fn plugin_failure_kind(error: &Failure) -> Option<FailureKind> {
    match error.code {
        abi::status::UNSUPPORTED => Some(FailureKind::Unsupported),
        abi::status::CANCELLED => Some(FailureKind::Cancelled),
        abi::status::FAILED => match error.kind {
            Some(kind)
                if kind != FailureKind::Cancelled && kind.is_retryable() == error.retryable =>
            {
                Some(kind)
            }
            _ => error.retryable.then_some(FailureKind::Transient),
        },
        _ => None,
    }
}

/// Lifecycle hooks restore the plugin's failure kind for the graph's retry
/// policy and callers; the plugin's cause stays in the chain.
fn lifecycle_failure(error: Failure) -> anyhow::Error {
    let kind = plugin_failure_kind(&error);
    let error = operation_failure(error);
    match kind {
        Some(kind) => LifecycleError::new(kind, error).into(),
        None => error,
    }
}

/// The host-side cause of a failure. A reaction's delivery classification
/// is restored as the typed [`DeliveryFailure`] the graph acts on, and a
/// kind the plugin reported as a [`ClassifiedError`], so
/// `downcast_ref` and [`drasi_contracts::failure_kind`] classify plugin
/// failures as they do in-process ones.
pub(super) fn plugin_operation_cause(error: Failure) -> anyhow::Error {
    if error.code == abi::status::PANICKED {
        return ComponentPanic::new(error).into();
    }
    if let Some(class) = error.delivery {
        return DeliveryFailure::new(class, error).into();
    }
    match error.kind.and(plugin_failure_kind(&error)) {
        Some(kind) => ClassifiedError::new(kind, error).into(),
        None => error.into(),
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    #[test]
    fn terminal_status_cannot_be_made_retryable_by_its_flag() {
        for (code, retryable, expected) in [
            (abi::status::FAILED, true, FailureDisposition::Retryable),
            (abi::status::FAILED, false, FailureDisposition::Terminal),
            (abi::status::PANICKED, true, FailureDisposition::Terminal),
            (abi::status::PROTOCOL, true, FailureDisposition::Terminal),
            (abi::status::CANCELLED, true, FailureDisposition::Terminal),
            (abi::status::CLOSED, true, FailureDisposition::Terminal),
            (u32::MAX, true, FailureDisposition::Terminal),
        ] {
            let error = operation_failure(Failure {
                code,
                message: "retained cause".into(),
                retryable,
                data: None,
                delivery: None,
                kind: None,
            })
            .context("host operation");
            assert_eq!(
                error
                    .downcast_ref::<ComponentOperationError>()
                    .unwrap()
                    .disposition,
                expected
            );
            let source = error
                .chain()
                .find_map(|source| source.downcast_ref::<Failure>())
                .unwrap();
            assert_eq!(source.code, code);
            assert_eq!(source.message, "retained cause");
            assert_eq!(
                error.chain().any(|cause| cause.is::<ComponentPanic>()),
                code == abi::status::PANICKED,
                "only PANICKED marks the generation as damaged"
            );
        }
    }

    #[test]
    fn a_plugin_failure_kind_crosses_the_abi_as_a_typed_cause() {
        let reported = Failure::from(
            anyhow::Error::new(drasi_contracts::SourceFailure::SchemaChanged(
                "orders".into(),
            ))
            .context("start replication"),
        );
        let decoded: Failure =
            serde_json::from_slice(&serde_json::to_vec(&reported).unwrap()).unwrap();
        assert_eq!(decoded.kind, Some(FailureKind::ResetRequired));

        let cause = plugin_operation_cause(decoded.clone()).context("host operation");
        assert_eq!(
            drasi_contracts::failure_kind(&cause),
            Some(FailureKind::ResetRequired)
        );
        assert!(cause
            .chain()
            .any(|cause| cause.downcast_ref::<ClassifiedError>().is_some()));
        assert!(format!("{cause:#}").contains("schema"));
        assert_eq!(
            lifecycle_failure(decoded)
                .downcast_ref::<LifecycleError>()
                .unwrap()
                .kind(),
            FailureKind::ResetRequired
        );
    }

    #[test]
    fn a_kind_that_contradicts_the_status_is_not_restored() {
        let mut failure = Failure::failed("refused");
        failure.kind = Some(FailureKind::Transient);
        assert_eq!(plugin_failure_kind(&failure), None);
        assert!(plugin_operation_cause(failure)
            .downcast_ref::<Failure>()
            .is_some());

        let mut failure = Failure::new(abi::status::PROTOCOL, "bad frame");
        failure.kind = Some(FailureKind::Authentication);
        assert_eq!(plugin_failure_kind(&failure), None);

        let failure = Failure::of_kind(FailureKind::Authentication, "token expired");
        assert_eq!(
            plugin_failure_kind(&failure),
            Some(FailureKind::Authentication)
        );
    }
}

pub(super) struct RemoteComponent {
    raw: abi::ComponentHandle,
    _plugin: Arc<PluginOwner>,
    pub(super) control: Mutex<ControlBinding>,
    stopping: AtomicBool,
    telemetry: Option<abi::telemetry::PluginTelemetry>,
    context_enabled: bool,
    timing: std::sync::OnceLock<Option<abi::telemetry::PluginTelemetry>>,
    timing_gap_reported: AtomicBool,
    timing_resolver: Mutex<Option<Arc<super::telemetry::timing::HostBridge>>>,
    has_timing_resolver: AtomicBool,
    retiring: AtomicBool,
    operations: Mutex<Vec<TrackedOperation>>,
}
struct TrackedOperation {
    code: u32,
    cancellation: OperationCancellation,
}
// SAFETY: the plugin handle and telemetry tables are only passed to the plugin's callbacks,
// which the ABI requires to be thread-safe; the other fields are thread-safe.
unsafe impl Send for RemoteComponent {}
// SAFETY: as for `Send` above.
unsafe impl Sync for RemoteComponent {}
impl RemoteComponent {
    pub(super) fn state(&self) -> *mut std::ffi::c_void {
        self.raw.state
    }
    unsafe fn new(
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
    fn table(&self) -> &abi::ComponentVtable {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { &*self.raw.vtable }
    }
    fn inspect(&self) -> anyhow::Result<InstanceMetadata> {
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
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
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
    pub(super) fn bind(&self, control: &abi::Control) -> std::result::Result<(), Failure> {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe {
            take_status(self.table().bind_control.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(self.raw.state, control))
        }
    }
    pub(super) fn begin(
        &self,
        code: u32,
        input: &[u8],
        transaction: Option<&abi::Transaction>,
    ) -> anyhow::Result<PluginOperation> {
        self.begin_inputs(code, input, &[], transaction)
    }

    pub(super) fn begin_inputs(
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

    pub(super) fn begin_delivery_reaction(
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
    fn begin_with(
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

    fn ensure_open(&self, code: u32) -> anyhow::Result<()> {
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
    fn begin_contextual(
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
            super::telemetry::timing::HostBridge::new(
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

    fn track(&self, code: u32, operation: &OperationFuture) {
        let mut operations = self.operations.lock_recover();
        operations.retain(|operation| operation.cancellation.is_active());
        operations.push(TrackedOperation {
            code,
            cancellation: operation.cancellation(),
        });
    }

    fn cancel_operations(&self) {
        self.cancel_operations_except(None);
    }

    fn cancel_operations_except(&self, preserved: Option<u32>) {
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
    pub(super) async fn call(&self, code: u32, input: &[u8]) -> anyhow::Result<PluginReply> {
        self.begin(code, input, None)?
            .await
            .map_err(operation_failure)
    }
    async fn call_inputs(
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
    async fn lifecycle(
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
    pub(super) async fn unit(&self, code: u32, input: &[u8]) -> anyhow::Result<()> {
        let reply = self.call(code, input).await?;
        reply.check_contexts(0)?;
        anyhow::ensure!(reply.is_empty(), "unit operation returned unexpected data");
        Ok(())
    }
    async fn unit_inputs(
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
    fn revoke_control(&self) {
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

/// A real graph component. Role-specific calls are checked at both ends;
/// unsupported interfaces return errors rather than falling back to legacy roles.
pub struct PluginComponentProxy {
    pub(super) inner: Arc<RemoteComponent>,
    telemetry_binding: Option<super::telemetry::PluginTelemetryBinding>,
    descriptor: ComponentDescriptor,
    /// The plugin's own declaration for this instance (its factory's pure
    /// describer), forwarded unchanged.
    description: drasi_lib::graph::ComponentDescription,
    metadata: FactoryMetadata,
    creation_request: drasi_plugin_sdk::wire::CreateRequest,
    pub(super) codec: Arc<BinaryEnvelopeCodec>,
    schemas: Vec<Arc<Schema>>,
    pending: bool,
    activated: bool,
    construction_scope: Option<drasi_plugin_sdk::wire::Scope>,
    bindings: SourceBindings,
    input_bindings: Vec<InputBinding>,
    batching: Option<abi::batching::PluginBatching>,
    output_snapshots: Option<super::output::snapshots::OutputSnapshotsBinding>,
    processing: Option<super::processing::ProcessingBinding>,
    bootstrap: Option<Box<super::bootstrap::consumer::BootstrapBinding>>,
    graph_bootstrap: Option<BootstrapPorts>,
    graph_bootstrap_bound: bool,
    /// An ordinary query's source-input bootstrap, bound at start together
    /// with any bootstrap edges from upstream components.
    query_bootstrap: Option<Arc<dyn SubscriberBootstrapProvider>>,
    bootstrap_relay: Option<Arc<BootstrapRelay>>,
    /// Serves this transformer's committed output on its bootstrap output.
    snapshot_server: Option<Arc<BootstrapSnapshotServer>>,
    /// Whether this activation decided if live delivery waits for the first
    /// bootstrap boundary.
    live_hold_decided: bool,
    /// The source library's bootstrap coordinator, registered for paired
    /// provider nodes while this source exists, and stopped after disposal when
    /// this source created it.
    source_coordinator: Option<SourceCoordinator>,
    graph_control: Option<ComponentControl>,
    bootstrap_replay: std::collections::VecDeque<InputEnvelope>,
    source_schema: Option<Arc<super::services::source_schema::PluginSourceSchemaReader>>,
    output_reads: Option<super::output::reads::PluginOutputReads>,
    state_reads: std::collections::BTreeMap<PortId, drasi_plugin_sdk::wire::StateReadMode>,
    query_descriptions: std::collections::BTreeMap<PortId, drasi_contracts::QueryDescription>,
    query_api: Option<Arc<QueryApi>>,
    query_construction: Option<Box<super::factory::query::QueryBinding>>,
    identity: Option<(
        Arc<super::IdentityResource>,
        drasi_plugin_sdk::ActivationCredentialContext,
    )>,
    /// On-demand credentials, open from START until STOP completes and
    /// during an erasing DISPOSE.
    credentials: Option<super::services::identity::CredentialBinding>,
    /// Durable component state; erased after an erasing DISPOSE succeeds.
    component_state: Option<super::services::component_state::ComponentStateBinding>,
    stop: tokio::sync::Mutex<StopState>,
    disposal: tokio::sync::Mutex<RetirementState>,
    update: tokio::sync::Mutex<Option<updates::UpdateState>>,
    /// Present only when the plugin exports management and this component's
    /// metadata declares it.
    management: Option<abi::management::PluginManagement>,
    /// The latest live assessment, whose fingerprint an accepted apply repeats.
    assessment: Mutex<Option<(drasi_plugin_sdk::wire::UpdateRequest, Assessment)>>,
}

pub(super) struct SourceCoordinator {
    pub(super) coordinator: Arc<super::PluginSourceBootstrapResource>,
    pub(super) owned: bool,
    _registration: super::bootstrap::coordination::SourceCoordinatorRegistration,
}

impl SourceCoordinator {
    pub(super) fn new(
        coordinator: Arc<super::PluginSourceBootstrapResource>,
        owned: bool,
        graph: Option<drasi_lib::graph::OutputCatalogue>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            _registration: coordinator.register(graph)?,
            coordinator,
            owned,
        })
    }
}

struct StopState {
    operation: Option<PluginOperation>,
    completed: bool,
    cleanup_complete: bool,
}

impl Default for StopState {
    fn default() -> Self {
        Self {
            operation: None,
            completed: false,
            cleanup_complete: true,
        }
    }
}

#[derive(Default)]
struct RetirementState {
    operation: Option<PluginOperation>,
    completed: bool,
}

#[derive(Default)]
pub(super) struct SourceBindings {
    pub(super) admission: Option<(
        Arc<SourceAdmission>,
        super::services::admission::AdmissionBinding,
    )>,
    pub(super) progress: Option<BoundProgress>,
    pub(super) input_progress: Option<Arc<QuerySourceProgress>>,
    pub(super) position_policy: Option<BoundPositionPolicy>,
}

pub(super) struct BoundProgress {
    pub(super) owner: Arc<QuerySourceProgress>,
    pub(super) binding: super::services::progress::ProgressBinding,
    pub(super) extension: abi::recovery::PluginRecovery,
    pub(super) retention: Option<drasi_core::interface::StorageDurability>,
}

/// The producer's exported ordering rule, read once at construction.
pub(super) struct BoundPositionPolicy {
    pub(super) extension: abi::position_policy::PluginPositionPolicy,
    pub(super) policy: Option<Arc<InputPositionPolicy>>,
}

#[cfg(test)]
mod position_policy_tests {
    use super::super::{tests::position_policy_fixture as fixture, PluginLibrary};
    use super::*;
    use drasi_contracts::MAX_SOURCE_POSITION_BYTES;
    use drasi_plugin_sdk as sdk;
    use futures::poll;

    #[tokio::test(flavor = "current_thread")]
    async fn position_policy_is_independent_of_pending_processing_and_component_lifetime(
    ) -> anyhow::Result<()> {
        let linked = PluginLibrary::from_definition(sdk::PluginDefinition::new(
            "fixture/position-policy",
            "1",
            fixture::factories(),
            vec![GraphChangeCodec::schema()],
        )?)?;
        let dynamic = super::super::factory::recovery_tests::recovery_fixture()?;
        for plugin in [linked, dynamic] {
            for role in [ComponentRole::Source, ComponentRole::Transformer] {
                let factory = plugin
                    .factories()
                    .iter()
                    .find(|factory| {
                        factory.metadata().role == role
                            && factory
                                .metadata()
                                .implementation
                                .name
                                .starts_with("fixture/position-policy-")
                    })
                    .unwrap();
                let id = ComponentId::try_new("cb2d99c8-7382-51f0-b4a1-a4391101b067")?;
                let mut proxy =
                    factory.create_component(id, serde_json::json!({"mode": "positions"}))?;
                proxy
                    .initialize(&crate::plugins::test_hooks::initialize_ctx())
                    .await?;
                let policy = proxy
                    .bindings
                    .position_policy
                    .as_ref()
                    .unwrap()
                    .policy
                    .clone()
                    .unwrap();
                assert_eq!(
                    policy.key(),
                    &SourceProgressKey::Source(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000004d"
                        )
                        .expect("fixture UUID")
                    )
                );
                assert_eq!(
                    proxy.recovery_contract(),
                    ComponentRecovery::default().with_consumer_positions(policy.clone())
                );
                proxy
                    .start(&crate::plugins::test_hooks::start_ctx())
                    .await?;
                let input = InputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("in")?,
                    envelope: GraphChangeCodec::encode_change(
                        drasi_core::models::SourceChange::Delete {
                            metadata: drasi_core::models::ElementMetadata {
                                reference: drasi_core::models::ElementReference::new(
                                    "source", "one",
                                ),
                                labels: Arc::from([Arc::from("Item")]),
                                effective_from: 1,
                            },
                        },
                        StreamId::try_new("source/out")?,
                        1,
                        None,
                    )?,
                };
                let mut pending = Box::pin(async {
                    if role == ComponentRole::Source {
                        proxy.next().await.map(|_| ())
                    } else {
                        proxy.transform(input).await.map(|_| ())
                    }
                });
                assert!(poll!(pending.as_mut()).is_pending());
                assert!(policy.is_after(&[0, 7], &[6, 90])?);
                assert!(!policy.is_after(&[1, 89], &[6, 90])?);
                assert!(!policy.is_after(&[1, 90], &[6, 90])?);
                assert!(policy.is_after(&[2, 1], &[6, 90]).is_err());
                assert!(policy.is_after(&[0, 1], &vec![0; MAX_SOURCE_POSITION_BYTES])?);
                assert!(policy
                    .is_after(&vec![0; MAX_SOURCE_POSITION_BYTES + 1], &[0])
                    .is_err());
                assert!(poll!(pending.as_mut()).is_pending());
                drop(pending);
                proxy.stop(&crate::plugins::test_hooks::stop_ctx()).await?;
                drop(proxy);
                // This is an immutable retained comparator, not a live reader;
                // the graph owns installation/revocation of its input policy.
                assert!(policy.is_after(&[0, 7], &[6, 90])?);
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn position_policy_comparison_panic_quarantines_pending_processing() -> anyhow::Result<()>
    {
        let plugin = PluginLibrary::from_definition(sdk::PluginDefinition::new(
            "fixture/position-panic",
            "1",
            fixture::factories(),
            vec![GraphChangeCodec::schema()],
        )?)?;
        let id = ComponentId::try_new("cb2d99c8-7382-51f0-b4a1-a4391101b067")?;
        let mut proxy =
            plugin.factories()[0].create_component(id, serde_json::json!({"mode":"positions"}))?;
        proxy
            .initialize(&crate::plugins::test_hooks::initialize_ctx())
            .await?;
        let policy = proxy
            .bindings
            .position_policy
            .as_ref()
            .unwrap()
            .policy
            .clone()
            .unwrap();
        proxy
            .start(&crate::plugins::test_hooks::start_ctx())
            .await?;
        let mut pending = Box::pin(proxy.next());
        assert!(poll!(pending.as_mut()).is_pending());
        let error = policy.is_after(&[255], &[0]).unwrap_err();
        assert!(error.downcast_ref::<ComponentPanic>().is_some());
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), pending)
            .await?
            .unwrap_err();
        assert!(error.chain().any(|cause| cause.is::<ComponentPanic>()));
        assert!(policy
            .is_after(&[0, 1], &[0])
            .unwrap_err()
            .downcast_ref::<ComponentPanic>()
            .is_some());
        proxy.stop(&crate::plugins::test_hooks::stop_ctx()).await?;
        Ok(())
    }
}

impl PluginComponentProxy {
    // INVARIANT: timing extension is configured once
    #[allow(clippy::expect_used)]
    pub(super) fn with_timing_extension(
        self,
        extension: Option<abi::telemetry::PluginTelemetry>,
    ) -> Self {
        self.inner
            .timing
            .set(extension)
            .expect("timing extension is configured once");
        self
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn new(
        raw: abi::ComponentHandle,
        metadata: FactoryMetadata,
        request: &drasi_plugin_sdk::wire::CreateRequest,
        codec: Arc<BinaryEnvelopeCodec>,
        schemas: Vec<Arc<Schema>>,
        plugin: Arc<PluginOwner>,
        bindings: SourceBindings,
        telemetry: Option<abi::telemetry::PluginTelemetry>,
        context_enabled: bool,
    ) -> anyhow::Result<Self> {
        let inner =
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            Arc::new(unsafe { RemoteComponent::new(raw, plugin, telemetry, context_enabled)? });
        let mut bindings = bindings;
        let actual = inner.inspect()?;
        let descriptor = metadata.descriptor(request.id.clone())?;
        anyhow::ensure!(
            (actual.descriptor == descriptor
                || actual.descriptor == metadata.data_descriptor(request.id.clone())?)
                && actual.capabilities == metadata.capabilities,
            "constructed component changed its descriptor/capabilities"
        );
        anyhow::ensure!(
            actual
                .queries
                .keys()
                .collect::<std::collections::BTreeSet<_>>()
                == metadata.capabilities.output_queries.iter().collect(),
            "constructed component changed its query read declarations"
        );
        metadata.configuration.validate(&inner.configuration()?)?;
        if let Some(progress) = &mut bindings.progress {
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            let bytes = unsafe {
                take_reply(progress.extension.inspect.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(inner.raw.state))?
            };
            let recovery: drasi_plugin_sdk::__host::progress::InstanceRecovery =
                drasi_plugin_sdk::__host::progress::decode(&bytes)?;
            progress.retention = recovery.retention;
        }
        if let Some(binding) = &mut bindings.position_policy {
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            let bytes = unsafe {
                take_reply(binding.extension.inspect.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(inner.raw.state))?
            };
            let declaration: drasi_plugin_sdk::input_position::PositionPolicyDeclaration =
                drasi_plugin_sdk::input_position::decode(&bytes)?;
            let mut raw = abi::position_policy::InputPositionPolicy::null();
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            unsafe {
                take_status(binding.extension.position_policy.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(inner.raw.state, &mut raw))?;
            }
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            binding.policy = unsafe { super::services::input_position::from_borrowed(raw)? };
            anyhow::ensure!(
                binding.policy.is_some() == declaration.position_policy,
                "producer changed its declared input position policy"
            );
        }
        Ok(Self {
            inner,
            telemetry_binding: None,
            descriptor,
            description: drasi_lib::graph::ComponentDescription::undeclared(),
            metadata,
            creation_request: request.clone(),
            codec,
            schemas,
            pending: false,
            activated: false,
            construction_scope: request.scope.clone(),
            bindings,
            batching: None,
            output_snapshots: None,
            processing: None,
            bootstrap: None,
            graph_bootstrap: None,
            graph_bootstrap_bound: false,
            query_bootstrap: None,
            bootstrap_relay: None,
            snapshot_server: None,
            live_hold_decided: false,
            source_coordinator: None,
            graph_control: None,
            bootstrap_replay: std::collections::VecDeque::new(),
            source_schema: None,
            output_reads: None,
            query_descriptions: actual.queries,
            state_reads: actual.state_reads,
            query_api: None,
            query_construction: None,
            input_bindings: Vec::new(),
            identity: None,
            credentials: None,
            component_state: None,
            stop: tokio::sync::Mutex::new(StopState::default()),
            disposal: tokio::sync::Mutex::new(RetirementState::default()),
            update: tokio::sync::Mutex::new(None),
            management: None,
            assessment: Mutex::new(None),
        })
    }
    pub(super) fn with_telemetry_binding(
        mut self,
        binding: Option<super::telemetry::PluginTelemetryBinding>,
    ) -> Self {
        self.telemetry_binding = binding;
        self
    }

    /// Bind an existing provider once, before activation. A progress-bound
    /// provider must retain this proxy's exact local processing-progress owner.
    pub fn bind_bootstrap_provider(
        &mut self,
        resource: Arc<super::PluginBootstrapResource>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.activated && self.bootstrap.is_none(),
            "bootstrap provider must bind once before activation"
        );
        self.install_bootstrap_provider(resource)?;
        self.description.local_seed = true;
        Ok(())
    }

    // Unlike a construction-time resource, the graph lane is rebound on each
    // activation. Both must still validate against the actual processing owner.
    fn install_bootstrap_provider(
        &mut self,
        resource: Arc<super::PluginBootstrapResource>,
    ) -> anyhow::Result<()> {
        let scope = self.construction_scope.as_ref().ok_or_else(|| {
            anyhow::anyhow!("bootstrap requires the actual component construction scope")
        })?;
        let (profile, input) = self
            .metadata
            .capabilities
            .bootstrap_input()
            .ok_or_else(|| anyhow::anyhow!("transformer does not declare provider bootstrap"))?;
        self.bootstrap = Some(Box::new(super::bootstrap::consumer::BootstrapBinding::new(
            resource,
            input.clone(),
            profile,
            scope,
            self.descriptor.id(),
            self.processing.as_ref(),
        )?));
        Ok(())
    }

    pub(super) fn with_source_schema(
        mut self,
        extension: Option<abi::source_schema::PluginSourceSchema>,
    ) -> anyhow::Result<Self> {
        self.source_schema = extension
            .map(|extension| {
                super::services::source_schema::PluginSourceSchemaReader::bind(
                    &self.inner,
                    extension,
                    self.metadata.role,
                )
            })
            .transpose()?
            .flatten();
        Ok(self)
    }
    /// Open the declared providers. The extension is required exactly when
    /// factory metadata declares output reads.
    pub(super) fn with_output_reads(
        mut self,
        extension: Option<abi::output_reads::PluginOutputReads>,
        follow: Option<abi::output_follow::PluginOutputFollow>,
    ) -> anyhow::Result<Self> {
        self.output_reads = super::output::reads::PluginOutputReads::bind(
            extension,
            follow,
            &self.inner,
            &self.descriptor,
            &self.metadata,
            &self.query_descriptions,
            &self.state_reads,
            &self.schemas,
            &self.codec,
        )?;
        if let Some(reads) = &self.output_reads {
            let readers = reads.readers();
            let queries: Vec<_> = readers
                .ports()
                .values()
                .filter_map(|port| port.query().cloned())
                .collect();
            anyhow::ensure!(
                queries.len() <= 1,
                "query API requires one declared query output"
            );
            if let Some(reader) = queries.into_iter().next() {
                self.query_api = Some(QueryApi::from_reader(
                    self.descriptor.id().clone(),
                    reader,
                    self.processing_progress_owner(),
                )?);
            }
        }
        Ok(self)
    }
    pub(super) fn with_identity(
        mut self,
        identity: Option<(
            Arc<super::IdentityResource>,
            drasi_plugin_sdk::ActivationCredentialContext,
        )>,
    ) -> Self {
        self.identity = identity;
        self
    }
    pub(super) fn with_credentials(
        mut self,
        credentials: Option<super::services::identity::CredentialBinding>,
    ) -> Self {
        self.credentials = credentials;
        self
    }
    pub(super) fn with_component_state(
        mut self,
        state: Option<super::services::component_state::ComponentStateBinding>,
    ) -> Self {
        self.component_state = state;
        self
    }
    pub(super) fn with_output_snapshots(
        mut self,
        snapshots: Option<super::output::snapshots::OutputSnapshotsBinding>,
    ) -> Self {
        self.output_snapshots = snapshots;
        self
    }
    pub(super) fn with_source_coordinator(
        mut self,
        coordinator: Option<SourceCoordinator>,
    ) -> Self {
        self.source_coordinator = coordinator;
        self
    }
    pub(super) fn with_processing(
        mut self,
        processing: Option<super::processing::ProcessingBinding>,
    ) -> Self {
        self.processing = processing;
        self
    }
    /// Bind the plugin's management table exactly when this component's
    /// metadata declares instance management.
    pub(super) fn set_description(&mut self, description: drasi_lib::graph::ComponentDescription) {
        self.description = description;
    }
    /// Attach the plugin's declaration for this instance.
    pub(super) fn with_description(
        mut self,
        description: drasi_lib::graph::ComponentDescription,
    ) -> Self {
        self.description = description;
        self
    }
    pub(super) fn with_management(
        mut self,
        extension: Option<abi::management::PluginManagement>,
    ) -> anyhow::Result<Self> {
        if !self.metadata.capabilities.management {
            return Ok(self);
        }
        let extension =
            extension.context("component declares management without the negotiated extension")?;
        extension
            .header
            .validate::<abi::management::PluginManagement>()?;
        anyhow::ensure!(
            extension.assess.is_some() && extension.apply.is_some(),
            "invalid management extension"
        );
        self.management = Some(extension);
        Ok(self)
    }
    /// Whether this is the source's very first start: its progress records no
    /// position for it and no completed configured bootstrap, and neither
    /// does any subscriber of its port view. `None` while that cannot be
    /// told yet, unless `wait` waits for the subscribers' saved progress. A
    /// port view itself is recovered as soon as it is loaded.
    async fn fresh_start(&self, wait: bool) -> anyhow::Result<Option<bool>> {
        let Some(progress) = &self.bindings.progress else {
            return Ok(None);
        };
        let key = SourceProgressKey::Source(self.descriptor.id().clone());
        let recorded = |snapshot: &SourceProgressSnapshot| {
            snapshot.bootstrap_complete || snapshot.checkpoints.contains_key(&key)
        };
        let owner = &progress.owner;
        let owners = if owner.is_port_view() {
            let snapshot = owner.snapshot();
            if !snapshot.recovered {
                return Ok(None);
            }
            if recorded(&snapshot) {
                return Ok(Some(false));
            }
            owner
                .subscriber_ids()
                .iter()
                .filter_map(|id| owner.subscriber_progress(id))
                .collect()
        } else {
            vec![owner.clone()]
        };
        for owner in owners {
            let snapshot = if wait {
                owner.wait_recovered().await?
            } else {
                let snapshot = owner.snapshot();
                if !snapshot.recovered {
                    return Ok(None);
                }
                snapshot
            };
            if recorded(&snapshot) {
                return Ok(Some(false));
            }
        }
        Ok(Some(true))
    }

    /// The lifecycle payload for one hook, bound to this object's identity.
    fn lifecycle_request(&self, scope: &OperationScope) -> LifecycleRequest {
        LifecycleRequest::new(
            scope.operation_id(),
            self.descriptor.id().as_str(),
            scope.generation(),
        )
        .with_deadline(scope.remaining())
    }
    pub(super) fn with_batching(
        mut self,
        extension: abi::batching::PluginBatching,
    ) -> anyhow::Result<Self> {
        extension
            .header
            .validate::<abi::batching::PluginBatching>()?;
        anyhow::ensure!(
            extension.policy.is_some() && self.metadata.role == ComponentRole::Reaction,
            "invalid reaction batching extension"
        );
        self.batching = Some(extension);
        self.batching()?;
        Ok(self)
    }
    pub fn metadata(&self) -> &FactoryMetadata {
        &self.metadata
    }

    /// Bind an existing query-result catalogue before graph registration and activation.
    /// An actual connected `QueryResultsOutlet` supplies live delivery and backpressure.
    pub fn bind_query_catalog(
        &mut self,
        catalog: QueryResultsCatalog,
        mode: drasi_lib::DispatchMode,
        capacity: usize,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.activated && !self.pending,
            "bind the query result catalogue before activation"
        );
        let api = self
            .query_api
            .as_ref()
            .context("component does not expose a query read capability")?;
        self.query_api = Some(api.with_graph_result_catalog(catalog, mode, capacity)?);
        Ok(())
    }

    pub(super) fn bind_query_construction(
        &mut self,
        construction: QueryConstruction,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.activated && !self.pending && self.query_construction.is_none(),
            "configured query resources must bind once before activation"
        );
        self.query_bootstrap = construction.bootstrap.clone();
        if let Some(clock) = &construction.scheduling {
            self.processing
                .as_ref()
                .context("query clock requires indexed processing")?
                .bind_clock(clock)?;
        }
        let api = self
            .query_api
            .as_ref()
            .context("query has no query reader")?;
        if let Some(counter) = &construction.transport_sequence {
            self.processing
                .as_ref()
                .context("query transport requires indexed processing")?
                .bind_transport(counter.clone())?;
        }
        if let Some(config) = &construction.configuration {
            self.query_api = Some(api.with_graph_configuration(
                config.clone(),
                construction.catalog.clone(),
                construction.default_dispatch_capacity,
            )?);
        } else if let Some(catalog) = &construction.catalog {
            self.query_api = Some(api.with_graph_result_catalog(
                catalog.clone(),
                drasi_lib::DispatchMode::Channel,
                construction.default_dispatch_capacity,
            )?);
        }
        self.query_construction = Some(Box::new(super::factory::query::QueryBinding {
            construction,
            session: None,
            observer: None,
            draining: false,
        }));
        Ok(())
    }

    async fn finish_query_drain(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        if !outputs.is_empty() || self.pending || !self.bootstrap_replay.is_empty() {
            return Ok(());
        }
        let Some(binding) = self
            .query_construction
            .as_mut()
            .filter(|binding| binding.draining)
        else {
            return Ok(());
        };
        let (sequence, generation, persistent) = self
            .query_api
            .as_ref()
            .context("query drain has no result reader")?
            .output_frontier()
            .await?;
        binding
            .session
            .as_mut()
            .context("query drain has no control session")?
            .complete(
                sequence,
                generation,
                persistent,
                binding.construction.options.publication,
            );
        binding.draining = false;
        Ok(())
    }

    /// Read the actual indexed owner's committed input progress. This data-only
    /// view supplies no local source-retirement proof. Stop revokes old views.
    pub fn committed_input_progress(
        &self,
    ) -> anyhow::Result<Option<drasi_contracts::SourceProgressView>> {
        Ok(self
            .processing
            .as_ref()
            .map(|processing| processing.committed_input_progress())
            .transpose()?
            .flatten())
    }

    /// State used by a bootstrap provider in this component's actual processing
    /// transaction domain. The handle is inactive until its owner is opened.
    pub fn bootstrap_state(&self) -> Option<Arc<dyn drasi_contracts::BootstrapState>> {
        self.processing
            .as_ref()
            .map(|processing| processing.bootstrap_state())
    }

    /// The local progress resource published by this exact processing owner.
    /// Sources/coordinators must bind this handle, not a same-named replacement.
    pub fn processing_progress_owner(&self) -> Option<Arc<QuerySourceProgress>> {
        self.processing
            .as_ref()
            .and_then(|processing| processing.progress_owner())
    }

    /// Acquire actual index resources before an asserted graph captures this
    /// component's recovery contract. Processing remains inactive until start.
    pub async fn prepare_processing(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.activated,
            "processing resources must prepare before activation"
        );
        let Some(processing) = &mut self.processing else {
            return Ok(());
        };
        let result = processing.prepare().await;
        if let Err(error) = result {
            return match processing.close().await {
                Ok(()) => Err(error),
                Err(cleanup) => Err(drasi_lib::error::OperationFailures::new(
                    "processing preparation and cleanup failed",
                    vec![error, cleanup],
                )
                .into()),
            };
        }
        Ok(())
    }

    fn begin_processing(&self) -> anyhow::Result<Option<super::processing::ProcessingCall>> {
        if let Some(processing) = &self.processing {
            processing.output_ready()?;
            processing.progress_call()
        } else {
            Ok(None)
        }
    }

    async fn outputs(
        &mut self,
        code: u32,
        input: &[u8],
        contexts: &[ExecutionContext],
    ) -> anyhow::Result<Vec<OutputEnvelope>> {
        if let Some(binding) = &self.telemetry_binding {
            binding.reset_processing_context()?;
        }
        let _query_timer = self.query_api.as_ref().map(|api| api.operation_timer());
        let progress_call = self
            .processing
            .as_ref()
            .map(|processing| processing.progress_call())
            .transpose()?
            .flatten();
        let reply = self.inner.call_inputs(code, input, contexts).await?;
        let result: wire::OutputBatch<'_> = wire::decode(&reply)?;
        anyhow::ensure!(
            result.query_observation.is_none() || self.metadata.capabilities.query_observations,
            "component returned undeclared query observations"
        );
        let observation = result
            .query_observation
            .map(|value| value.into_observation())
            .transpose()?;
        anyhow::ensure!(
            !result.pending || self.metadata.capabilities.continuations,
            "component returned undeclared continuation work"
        );
        reply.check_contexts(result.outputs.len())?;
        let total = result.outputs.len();
        let outputs = result
            .outputs
            .into_iter()
            .enumerate()
            .map(|(index, output)| {
                Ok(output
                    .into_output(&self.codec)?
                    .with_execution_context(reply.context(index, total)?))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        for output in &outputs {
            wire::check_port(
                &self.descriptor,
                &output.port,
                &output.envelope,
                PortDirection::Output,
            )?;
        }
        self.pending = result.pending;
        if let Some(api) = &self.query_api {
            api.observe_progress(&outputs, observation.as_ref())?;
            if let Some(reads) = self.output_reads.as_ref().filter(|_| observation.is_some()) {
                reads.published();
            }
        } else {
            anyhow::ensure!(
                observation.is_none(),
                "query observation has no query reader"
            );
        }
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(outputs)
    }
    fn input(&self, input: &InputEnvelope) -> anyhow::Result<Vec<u8>> {
        wire::check_port(
            &self.descriptor,
            &input.port,
            &input.envelope,
            PortDirection::Input,
        )?;
        wire::encode(&wire::Envelope::input(input, &self.codec)?)
    }
    pub(super) fn into_transactional(self) -> anyhow::Result<PluginTransactionalProxy> {
        anyhow::ensure!(
            self.bindings.input_progress.is_none(),
            "graph-owned volatile input progress cannot be used inside a transaction"
        );
        anyhow::ensure!(
            self.metadata.capabilities.transactional,
            "component is not a transaction participant"
        );
        anyhow::ensure!(
            !self.metadata.capabilities.input_binding_updates,
            "transaction steps cannot receive graph input-binding updates"
        );
        let schema = |direction| -> anyhow::Result<Arc<Schema>> {
            let port = self
                .descriptor
                .ports()
                .iter()
                .find(|port| port.direction() == direction)
                .ok_or_else(|| anyhow::anyhow!("missing transaction port"))?;
            self.schemas
                .iter()
                .find(|schema| schema.descriptor() == port.schema())
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("missing transaction schema"))
        };
        let input = schema(PortDirection::Input)?;
        let output = schema(PortDirection::Output)?;
        Ok(PluginTransactionalProxy {
            component: self,
            input,
            output,
        })
    }
}
/// A source's control handler: bootstrap requests are relayed from
/// the provider on the source's bootstrap input; other messages reach the
/// plugin's own handler, if it has one.
/// Routes bootstrap requests to the component's relay or snapshot server and
/// every other control message to the component.
struct BootstrapControl {
    bootstrap: Arc<dyn ControlHandler>,
    handler: Option<Arc<dyn ControlHandler>>,
}

#[async_trait]
impl ControlHandler for BootstrapControl {
    async fn on_message(
        &self,
        message: PeerMessage,
        control: ComponentControl,
    ) -> anyhow::Result<()> {
        if matches!(
            message.notification,
            ControlNotification::BootstrapRequest(_)
        ) {
            return self.bootstrap.on_message(message, control).await;
        }
        match &self.handler {
            Some(handler) => handler.on_message(message, control).await,
            None => Ok(()),
        }
    }
}

impl PluginComponentProxy {
    /// Bind graph bootstrap: a transformer with connected bootstrap inputs
    /// reads its snapshot from them. A query's bootstrap resource is its
    /// component-wide seed and replaces them; without either it keeps a
    /// directly bound provider, or none.
    fn bind_graph_bootstrap(&mut self) -> anyhow::Result<()> {
        if self.bootstrap.is_some() {
            return Ok(());
        }
        let provider: Arc<dyn SubscriberBootstrapProvider> = match (
            self.query_bootstrap.clone(),
            &self.graph_bootstrap,
            &self.graph_control,
        ) {
            (Some(seed), _, _) => seed,
            (None, Some(ports), Some(control)) if !ports.inputs().is_empty() => {
                let scope = self
                    .construction_scope
                    .as_ref()
                    .context("graph bootstrap requires the actual component construction scope")?;
                // A query asks every producer for only the labels it reads.
                let labels = self
                    .query_construction
                    .as_ref()
                    .map(|binding| binding.construction.bootstrap_labels())
                    .transpose()?
                    .flatten();
                PipeBootstrapProvider::new_with_labels(
                    scope.graph_id.clone(),
                    ports.clone(),
                    control.clone(),
                    self.processing
                        .as_ref()
                        .and_then(super::processing::ProcessingBinding::progress_owner),
                    labels,
                )?
            }
            _ => return Ok(()),
        };
        self.install_bootstrap_provider(Arc::new(super::PluginBootstrapResource(provider)))?;
        self.graph_bootstrap_bound = true;
        Ok(())
    }
}

impl Drop for PluginComponentProxy {
    fn drop(&mut self) {
        if let Some(schema) = self.source_schema.take() {
            schema.retire();
        }
        if let Some(reads) = self.output_reads.take() {
            reads.retire();
        }
        self.output_snapshots.take();
        self.bindings.admission.take();
        self.bindings.progress.take();
        self.inner.revoke_control();
    }
}

#[async_trait]
impl Component for PluginComponentProxy {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        self.description.clone()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn bind_query_test_support(
        &mut self,
        inspector: &GraphInspector,
        generation: ComponentGeneration,
    ) {
        if let Some(binding) = &mut self.query_construction {
            binding.observer = binding
                .construction
                .scheduling
                .as_ref()
                .and_then(|scheduling| {
                    scheduling.observe_query(inspector, self.descriptor.id().clone(), generation)
                });
        }
    }
    fn query_api(&self) -> Option<Arc<QueryApi>> {
        self.query_api.clone()
    }
    fn source_schema_reader(&self) -> Option<Arc<dyn SourceSchemaReader>> {
        self.source_schema
            .as_ref()
            .map(|reader| reader.clone() as Arc<dyn SourceSchemaReader>)
    }
    fn output_readers(&self) -> OutputReaders {
        self.output_reads
            .as_ref()
            .map_or_else(OutputReaders::default, |reads| reads.readers())
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        if let Some(processing) = &self.processing {
            if processing.progress_owner().is_some() {
                return processing.recovery_contract();
            }
        }
        let recovery = match &self.bindings.progress {
            Some(progress) => {
                progress
                    .retention
                    .map_or_else(ComponentRecovery::default, |retention| {
                        ComponentRecovery::admitted(retention)
                            .replay_until(progress.owner.component_id().clone())
                    })
            }
            None => ComponentRecovery::default(),
        };
        let recovery = match self
            .bindings
            .position_policy
            .as_ref()
            .and_then(|binding| binding.policy.clone())
        {
            Some(policy) => recovery.with_consumer_positions(policy),
            None => recovery,
        };
        match &self.bindings.input_progress {
            Some(progress) => recovery.with_volatile_input_progress(progress.clone()),
            None => recovery,
        }
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        let value = self.inner.configuration()?;
        self.metadata.configuration.validate(&value)?;
        Ok(value)
    }
    #[allow(
        clippy::misnamed_getters,
        reason = "factory construction bindings and component updates are distinct capabilities"
    )]
    fn binds_inputs(&self) -> bool {
        self.metadata.capabilities.input_binding_updates
    }
    async fn bind_inputs(&mut self, bindings: &[InputBinding]) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.metadata.capabilities.input_binding_updates,
            "component does not support input-binding updates"
        );
        self.inner
            .unit(abi::operation::BIND_INPUTS, &wire::encode(&bindings)?)
            .await?;
        self.input_bindings = bindings.to_vec();
        Ok(())
    }
    fn bind_control(&mut self, control: ComponentControl) {
        self.graph_control = Some(control.clone());
        if self.metadata.capabilities.control {
            control::bind(&self.inner, control);
        }
    }
    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        if let Some(processing) = &self.processing {
            processing.bind_bootstrap_ports(&ports);
        }
        match self.metadata.role {
            ComponentRole::Source => {
                // The provider's watermarks are the native source's own
                // positions, so they are the handover boundary unchanged.
                // One relay serves every activation, so the published control
                // handler stays current. Requests wait until `start` begins
                // an activation with the bound provider input.
                let relay = self
                    .bootstrap_relay
                    .get_or_insert_with(|| BootstrapRelay::new(Arc::new(|_| Ok(Vec::new()))));
                relay.end_activation();
                relay.bind(ports);
                // The plugin source answers whether a returning subscriber's
                // position can still be re-read, so a lost position resets
                // or fails only that subscriber at its start.
                if self.metadata.capabilities.reread_check {
                    let remote = self.inner.clone();
                    relay.bind_reread(Arc::new(move |after| {
                        let remote = remote.clone();
                        Box::pin(async move {
                            wire::decode(
                                &remote
                                    .call(abi::operation::REREAD_CHECK, &wire::encode(&after)?)
                                    .await?,
                            )
                        })
                    }));
                }
            }
            ComponentRole::Transformer => {
                if let Some((snapshot, replay)) = self
                    .metadata
                    .capabilities
                    .output_snapshots
                    .first()
                    .and_then(|port| {
                        self.output_readers().ports().get(port).and_then(|readers| {
                            Some((readers.snapshot()?.clone(), readers.replay().cloned()))
                        })
                    })
                {
                    let server = self
                        .snapshot_server
                        .get_or_insert_with(|| BootstrapSnapshotServer::new(snapshot, replay));
                    server.bind(ports.clone());
                }
                if self.metadata.capabilities.provider_bootstrap().is_some() {
                    self.graph_bootstrap = Some(ports);
                }
            }
            _ => {}
        }
    }
    fn worker_failures(&self) -> Option<Arc<dyn WorkerFailures>> {
        Some(Arc::new(PluginWorkerFailures(self.inner.clone())))
    }
    fn control_handler(&self) -> Option<Arc<dyn ControlHandler>> {
        let handler = self
            .metadata
            .capabilities
            .control
            .then(|| Arc::new(control::Handler(self.inner.clone())) as Arc<dyn ControlHandler>);
        let bootstrap = match (&self.bootstrap_relay, &self.snapshot_server) {
            (Some(relay), _) => relay.clone() as Arc<dyn ControlHandler>,
            (None, Some(server)) => server.clone() as Arc<dyn ControlHandler>,
            (None, None) => return handler,
        };
        Some(Arc::new(BootstrapControl { bootstrap, handler }))
    }
    fn requires_readiness_confirmation(&self) -> bool {
        self.metadata.capabilities.readiness
    }
    async fn initialize(&mut self, context: &InitializeContext) -> anyhow::Result<()> {
        let request = self.lifecycle_request(context.scope());
        self.inner
            .lifecycle(
                abi::operation::INITIALIZE,
                &request,
                context.scope().cancellation(),
            )
            .await
    }
    async fn pause(&mut self, context: &PauseContext) -> anyhow::Result<()> {
        let request = self.lifecycle_request(context.scope());
        self.inner
            .lifecycle(
                abi::operation::PAUSE,
                &request,
                context.scope().cancellation(),
            )
            .await
    }
    async fn resume(&mut self, context: &ResumeContext) -> anyhow::Result<()> {
        let request = self.lifecycle_request(context.scope());
        self.inner
            .lifecycle(
                abi::operation::RESUME,
                &request,
                context.scope().cancellation(),
            )
            .await
    }
    fn management(&self) -> Option<&dyn ComponentManagement> {
        self.management
            .is_some()
            .then_some(self as &dyn ComponentManagement)
    }
    fn management_mut(&mut self) -> Option<&mut dyn ComponentManagement> {
        if self.management.is_some() {
            Some(self)
        } else {
            None
        }
    }
    async fn start(&mut self, context: &StartContext) -> anyhow::Result<()> {
        if context.scope().cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled().into());
        }
        anyhow::ensure!(
            self.update
                .get_mut()
                .as_ref()
                .is_none_or(updates::UpdateState::permits_activation),
            "component cannot start with an unfinished or damaging update"
        );
        if self.inner.stopping.load(Ordering::Acquire)
            || self.inner.retiring.load(Ordering::Acquire)
        {
            return Err(operation_failure(Failure::closed()));
        }
        self.bind_graph_bootstrap()?;
        let unconnected = context.unconnected_inputs()
            && self.graph_bootstrap.is_some()
            && self.bootstrap.is_none()
            && self.query_bootstrap.is_none();
        // Connected inputs, none of which carries initial state: an empty
        // bootstrap initializes a transformer configured to bootstrap.
        let stateless_inputs = !unconnected
            && self.bootstrap.is_none()
            && self
                .graph_bootstrap
                .as_ref()
                .is_some_and(|ports| ports.inputs().is_empty());
        anyhow::ensure!(
            self.metadata.capabilities.provider_bootstrap().is_none()
                || self.metadata.capabilities.durable_bootstrap.is_some()
                || self.metadata.capabilities.bootstrap_optional
                || unconnected
                || self.bootstrap.is_some(),
            "bootstrap consumer requires a bound provider"
        );
        anyhow::ensure!(
            !self
                .bootstrap
                .as_ref()
                .is_some_and(|binding| binding.needs_cleanup()),
            "bootstrap requires successful cleanup before restarting"
        );
        if self.metadata.capabilities.durable_bootstrap.is_some()
            || self.metadata.capabilities.bootstrap_optional
        {
            let status: drasi_contracts::BootstrapStatus = wire::decode(
                &self
                    .inner
                    .call(abi::operation::BOOTSTRAP_STATUS, &[])
                    .await?,
            )?;
            anyhow::ensure!(
                unconnected || stateless_inputs || status.configured == self.bootstrap.is_some(),
                "bootstrap configuration requires its actual provider before initialization"
            );
        }
        self.activated = true;
        *self.stop.get_mut() = StopState::default();
        self.stop.get_mut().cleanup_complete = false;
        if let Some(reads) = &self.output_reads {
            reads.advance();
        }
        if let Some(schema) = &self.source_schema {
            schema.advance();
        }
        {
            let binding = self.inner.control.lock_checked("control binding")?;
            if let Some(error) = &binding.error {
                return Err(operation_failure(error.clone()));
            }
        }
        // Caller-owned resolution is cancelled with this activation. Nothing is
        // cached on the proxy or sent to native code until resolution succeeds.
        let mut request = self.lifecycle_request(context.scope());
        request.unconnected_inputs = unconnected;
        request.state_subscribers = context.state_subscribers();
        request = request.with_output_sequence_floors(context.output_sequence_floors().clone());
        if let Some(relay) = &self.bootstrap_relay {
            relay.begin_activation();
            self.live_hold_decided = false;
            request = request.with_fresh_start(self.fresh_start(false).await?);
        }
        if let Some((identity, endpoint)) = &self.identity {
            request = request.with_credentials(identity.resolve(endpoint).await?);
        }
        if self.inner.stopping.load(Ordering::Acquire) {
            return Err(operation_failure(Failure::closed()));
        }
        if let Some(binding) = &self.output_snapshots {
            binding.activate()?;
        }
        if let Some(binding) = &self.credentials {
            binding.activate()?;
        }
        if let Some(processing) = &mut self.processing {
            processing.clear_failed_start()?;
        }
        let progress_call = self
            .processing
            .as_ref()
            .map(|processing| processing.progress_call())
            .transpose()?
            .flatten();
        let result = async {
            if let Some(processing) = &mut self.processing {
                processing.open().await?;
            }
            self.inner
                .lifecycle(
                    abi::operation::START,
                    &request,
                    context.scope().cancellation(),
                )
                .await?;
            if let Some(bootstrap) = &mut self.bootstrap {
                let bindings = self
                    .metadata
                    .capabilities
                    .input_binding_updates
                    .then_some(self.input_bindings.as_slice());
                self.bootstrap_replay = Box::pin(bootstrap.initialize(
                    &self.inner,
                    &self.codec,
                    bindings,
                    self.processing.as_mut().zip(context.rebuild_destinations()),
                    context.retained_inputs(),
                ))
                .await?
                .into();
            } else if unconnected
                || self.metadata.capabilities.durable_bootstrap.is_some()
                || self.metadata.capabilities.bootstrap_optional
            {
                if !unconnected {
                    let status: drasi_contracts::BootstrapStatus = wire::decode(
                        &self
                            .inner
                            .call(abi::operation::BOOTSTRAP_STATUS, &[])
                            .await?,
                    )?;
                    anyhow::ensure!(
                        stateless_inputs && status.configured
                            || !status.configured && status.complete,
                        "durable bootstrap requires a bound provider"
                    );
                }
                let completion = if self.metadata.capabilities.quiescent_bootstrap.is_none() {
                    wire::encode(&drasi_plugin_sdk::__host::bootstrap::Completed::from(
                        drasi_contracts::BootstrapCompletion::default(),
                    ))?
                } else {
                    Vec::new()
                };
                self.inner
                    .unit(abi::operation::BOOTSTRAP_COMPLETE, &completion)
                    .await?;
            }
            if let Some(processing) = &self.processing {
                processing.progress_ready()?;
                if let Some(binding) = &mut self.query_construction {
                    if let Some(scheduling) = &binding.construction.scheduling {
                        processing.bind_scheduling(scheduling)?;
                        binding.session = scheduling.connect_test_control()?;
                    }
                }
            }
            if let Some(api) = &self.query_api {
                api.initialize_progress().await?;
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        let owned_cleanup = self.bootstrap.is_some()
            || self
                .metadata
                .capabilities
                .committed_input_progress
                .is_some();
        match result {
            Err(error) if owned_cleanup => {
                let scope = context.scope();
                let cleanup = StopContext::new(
                    OperationScope::new(
                        format!("{}/abort", scope.operation_id()),
                        scope.component_id(),
                        scope.generation(),
                        scope.deadline(),
                        scope.cancellation().clone(),
                    ),
                    StopMode::Abort,
                );
                let cleaned = self.stop(&cleanup).await.and_then(|()| {
                    self.processing
                        .as_mut()
                        .map_or(Ok(()), |processing| processing.fail_start())
                });
                match cleaned {
                    Ok(()) => Err(error),
                    Err(cleanup) => Err(drasi_lib::error::OperationFailures::new(
                        "startup and owned initialization cleanup failed",
                        vec![error, cleanup],
                    )
                    .into()),
                }
            }
            Err(error) => {
                if let Some(binding) = &self.output_snapshots {
                    binding.deactivate();
                }
                if let Some(binding) = &self.credentials {
                    binding.deactivate();
                }
                if let Some(processing) = &mut self.processing {
                    let closed = processing.close().await;
                    if let Err(cleanup) = closed.and_then(|()| processing.fail_start()) {
                        return Err(drasi_lib::error::OperationFailures::new(
                            "startup and indexed processing cleanup failed",
                            vec![error, cleanup],
                        )
                        .into());
                    }
                }
                Err(error)
            }
            Ok(()) => {
                self.pending = self.metadata.capabilities.startup_continuation;
                if let Some(reads) = &self.output_reads {
                    reads.recovery_ready();
                }
                if let Some(call) = progress_call {
                    call.complete();
                }
                Ok(())
            }
        }
    }
    async fn stop(&mut self, context: &StopContext) -> anyhow::Result<()> {
        if self.inner.retiring.load(Ordering::Acquire) {
            return Err(operation_failure(Failure::closed()));
        }
        let cleanup_call = self
            .processing
            .as_ref()
            .map(|processing| processing.cleanup_call())
            .transpose()?
            .flatten();
        self.inner
            .cancel_operations_except(Some(abi::operation::STOP));
        if let Some(relay) = &self.bootstrap_relay {
            relay.end_activation();
        }
        if let Some(reads) = &self.output_reads {
            reads.advance();
        }
        if let Some(schema) = &self.source_schema {
            schema.advance();
        }
        if let Some(binding) = &mut self.query_construction {
            binding.session.take();
            binding.draining = false;
            if let Some(scheduling) = &binding.construction.scheduling {
                scheduling.suspend();
            }
        }
        self.inner.stopping.store(true, Ordering::Release);
        if let Some(processing) = &self.processing {
            processing.suspend_progress()?;
        }
        if let Some(bootstrap) = &mut self.bootstrap {
            bootstrap.stop().await?;
        }
        // An activation's control attachment may be retired. Bind the actual
        // edge again on start; an explicitly supplied provider is unaffected.
        if self.graph_bootstrap_bound {
            self.bootstrap = None;
            self.graph_bootstrap_bound = false;
        }
        if !self.stop.get_mut().completed {
            if self.stop.get_mut().operation.is_none() {
                let request = self
                    .lifecycle_request(context.scope())
                    .with_stop_mode(context.mode());
                self.stop.get_mut().operation = Some(self.inner.begin(
                    abi::operation::STOP,
                    &wire::encode(&request)?,
                    None,
                )?);
            }
            // Retain the accepted STOP and its readers across caller cancellation
            // or timeout. A retry polls this same operation.
            let result = self
                .stop
                .get_mut()
                .operation
                .as_mut()
                .context("owned stop operation")?
                .await;
            self.stop.get_mut().operation.take();
            anyhow::ensure!(
                result.map_err(lifecycle_failure)?.is_empty(),
                "unit operation returned unexpected data"
            );
            self.stop.get_mut().completed = true;
        }
        if let Some(binding) = &self.output_snapshots {
            binding.deactivate();
        }
        if let Some(binding) = &self.credentials {
            binding.deactivate();
        }
        if let Some(binding) = &self.output_snapshots {
            binding.ensure_quiesced()?;
        }
        self.inner
            .timing_resolver
            .lock_checked("timing resolver")?
            .take();
        self.inner
            .has_timing_resolver
            .store(false, Ordering::Release);
        if let Some(processing) = &mut self.processing {
            processing.close().await?;
        }
        self.stop.get_mut().cleanup_complete = true;
        self.bootstrap_replay.clear();
        if let Some(reads) = &self.output_reads {
            reads.recovery_ready();
        }
        self.inner.stopping.store(false, Ordering::Release);
        if let Some(call) = cleanup_call {
            call.complete();
        }
        Ok(())
    }
    async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
        let erase = context.erases_owned_state();
        anyhow::ensure!(
            !erase || self.metadata.capabilities.erases_owned_state,
            "component does not support permanent state removal"
        );
        anyhow::ensure!(
            self.stop.get_mut().cleanup_complete && !self.inner.stopping.load(Ordering::Acquire),
            "disposal requires successfully stopped work"
        );
        self.inner
            .cancel_operations_except(Some(abi::operation::DISPOSE));
        self.inner.retiring.store(true, Ordering::Release);
        if let Some(schema) = &self.source_schema {
            schema.retire();
        }
        if let Some(reads) = &self.output_reads {
            reads.retire();
        }
        let mut request = self.lifecycle_request(context.scope()).with_dispose(
            context.reason(),
            context.intent(),
            context.attempt(),
        );
        if !erase {
            if let Some(processing) = &mut self.processing {
                processing.close().await?;
            }
            return self.run_dispose(&request).await;
        }
        // Erasure may have to reach the external system without any start in
        // this process, so a bound factory receives freshly resolved
        // activation credentials. A retry that polls the accepted operation
        // resolves nothing.
        if let Some((identity, endpoint)) = &self.identity {
            let state = self.disposal.get_mut();
            if !state.completed && state.operation.is_none() {
                request = request.with_credentials(identity.resolve(endpoint).await?);
            }
        }
        // Erasure needs the owned processing state open while native code
        // removes it; it is closed again whatever the outcome.
        self.activated = true;
        if let Some(binding) = &self.credentials {
            binding.activate()?;
        }
        let result = async {
            let state = self.disposal.get_mut();
            if !state.completed && state.operation.is_none() {
                if let Some(processing) = &mut self.processing {
                    if processing.needs_cleanup()? {
                        processing.close().await?;
                    }
                    processing.open().await?;
                }
            }
            self.run_dispose(&request).await?;
            // The plugin may read its state while erasing; the Host removes it
            // after, idempotently on a retried disposal.
            if let Some(binding) = &self.component_state {
                binding.erase().await?;
            }
            Ok(())
        }
        .await;
        if let Some(binding) = &self.credentials {
            binding.deactivate();
        }
        let cleanup = match &mut self.processing {
            Some(processing) => processing.close().await,
            None => Ok(()),
        };
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
            (Err(error), Err(cleanup)) => Err(drasi_lib::error::OperationFailures::new(
                "state erasure and processing cleanup failed",
                vec![error, cleanup],
            )
            .into()),
        }
    }
}

impl PluginComponentProxy {
    /// The bootstrap relay a source serves its subscribers' sessions with.
    #[cfg(test)]
    pub(super) fn bootstrap_relay(&self) -> Option<Arc<BootstrapRelay>> {
        self.bootstrap_relay.clone()
    }

    /// Retain an accepted DISPOSE across caller cancellation; a retry polls it.
    async fn run_dispose(&mut self, request: &LifecycleRequest) -> anyhow::Result<()> {
        let state = self.disposal.get_mut();
        if state.completed {
            return Ok(());
        }
        if state.operation.is_none() {
            state.operation = Some(self.inner.begin(
                abi::operation::DISPOSE,
                &wire::encode(request)?,
                None,
            )?);
        }
        let result = state
            .operation
            .as_mut()
            .context("owned dispose operation")?
            .await;
        state.operation.take();
        anyhow::ensure!(
            result.map_err(lifecycle_failure)?.is_empty(),
            "disposal returned unexpected data"
        );
        state.completed = true;
        if let Some(source) = self
            .source_coordinator
            .as_ref()
            .filter(|source| source.owned)
        {
            // Each bootstrap session reports its own failure to its consumer; a
            // session cut short by the stop must not fail the source's disposal.
            if let Err(error) =
                drasi_lib::graph::ResourceCleanup::shutdown(source.coordinator.as_ref()).await
            {
                log::warn!(
                    "Source {} bootstrap coordinator stopped with a failed session: {error:#}",
                    self.descriptor.id()
                );
            }
        }
        Ok(())
    }
}
#[async_trait]
impl EnvelopeSource for PluginComponentProxy {
    fn recovery_progress(&self) -> Option<Arc<QuerySourceProgress>> {
        self.bindings
            .progress
            .as_ref()
            .map(|progress| progress.owner.clone())
    }
    fn admission(&self) -> Option<Arc<SourceAdmission>> {
        self.bindings
            .admission
            .as_ref()
            .map(|(admission, _)| admission.clone())
    }
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        if let Some(relay) = self.bootstrap_relay.clone() {
            if !self.live_hold_decided {
                if relay.relays_sessions() && self.fresh_start(true).await? == Some(true) {
                    relay.hold_live();
                }
                self.live_hold_decided = true;
            }
            relay.live_released().await;
        }
        let reply = self.inner.call(abi::operation::NEXT, &[]).await?;
        let output: Option<wire::Envelope<'_>> = wire::decode(&reply)?;
        reply.check_contexts(usize::from(output.is_some()))?;
        let output = output
            .map(|output| {
                Ok::<_, anyhow::Error>(
                    output
                        .into_output(&self.codec)?
                        .with_execution_context(reply.context(0, 1)?),
                )
            })
            .transpose()?;
        if let Some(output) = &output {
            wire::check_port(
                &self.descriptor,
                &output.port,
                &output.envelope,
                PortDirection::Output,
            )?;
        }
        Ok(output)
    }
}
#[async_trait]
impl Transformer for PluginComponentProxy {
    fn processing_context(&self) -> Option<ExecutionContext> {
        self.telemetry_binding
            .as_ref()
            .and_then(|binding| binding.processing_context())
    }

    fn observes_input(&self, input: &InputEnvelope) -> bool {
        self.telemetry_binding
            .as_ref()
            .is_some_and(|binding| binding.query_observations_active())
            && GraphChangeCodec::is_futures_due(&input.envelope)
    }

    async fn bind_output_destinations(
        &mut self,
        bindings: &drasi_lib::graph::OutputBindings,
    ) -> anyhow::Result<()> {
        match &mut self.processing {
            Some(processing) => processing.bind_outputs(bindings).await?,
            None => {
                anyhow::ensure!(
                    bindings.destinations().is_empty(),
                    "transformer does not track durable output destinations"
                );
            }
        }
        if self.metadata.capabilities.durable_output {
            let call = self
                .processing
                .as_ref()
                .context("durable processing")?
                .progress_call()?;
            self.inner
                .unit(abi::operation::DELIVERY_RESUME, &[])
                .await?;
            self.pending = true;
            if let Some(call) = call {
                call.complete();
            }
        }
        Ok(())
    }
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let progress_call = self.begin_processing()?;
        let scope = drasi_lib::observability::ExecutionScope::for_input(&input.execution_context);
        let bytes = self.input(&input)?;
        let outputs = scope
            .scope(self.outputs(
                abi::operation::TRANSFORM,
                &bytes,
                &[input.execution_context],
            ))
            .await?;
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(outputs)
    }
    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        let progress_call = self.begin_processing()?;
        let contexts = outputs
            .iter()
            .map(|output| output.execution_context.clone())
            .collect::<Vec<_>>();
        let outputs = outputs
            .iter()
            .map(|output| wire::Envelope::output(output, &self.codec))
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.inner
            .unit_inputs(
                abi::operation::DELIVERY_COMPLETED,
                &wire::encode(&outputs)?,
                &contexts,
            )
            .await?;
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(())
    }
    fn has_pending_emissions(&self) -> bool {
        self.pending
            || !self.bootstrap_replay.is_empty()
            || self
                .query_construction
                .as_ref()
                .is_some_and(|binding| binding.draining)
    }
    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        if !self.pending {
            if let Some(input) = self.bootstrap_replay.front().cloned() {
                let outputs = self.transform(input).await?;
                self.bootstrap_replay.pop_front();
                return Ok(outputs);
            }
        }
        let progress_call = self.begin_processing()?;
        let outputs = self.outputs(abi::operation::CONTINUE, &[], &[]).await?;
        self.finish_query_drain(&outputs).await?;
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(outputs)
    }
    fn wakeup_source(&self) -> Option<Arc<dyn WakeupSource>> {
        if let Some(binding) = &self.query_construction {
            if binding.construction.scheduling.is_some() {
                return binding
                    .session
                    .as_ref()
                    .and_then(QuerySchedulingSession::wakeup_source);
            }
        }
        self.metadata
            .capabilities
            .wakeups
            .then(|| Arc::new(PluginWakeup(self.inner.clone())) as Arc<dyn WakeupSource>)
    }
    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        if !self.pending && self.bootstrap_replay.is_empty() {
            if let Some(binding) = &mut self.query_construction {
                if let Some(session) = &mut binding.session {
                    if !session.begin() {
                        return Ok(Vec::new());
                    }
                    binding.draining = true;
                }
            }
        }
        let progress_call = self.begin_processing()?;
        let outputs = self.outputs(abi::operation::ON_WAKEUP, &[], &[]).await?;
        self.finish_query_drain(&outputs).await?;
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(outputs)
    }
}
#[async_trait]
impl EnvelopeReaction for PluginComponentProxy {
    fn batching(&self) -> anyhow::Result<Option<ReactionBatching>> {
        let Some(extension) = &self.batching else {
            return Ok(None);
        };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let bytes = unsafe {
            take_reply(extension.policy.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(self.inner.state()))
            .map_err(operation_failure)?
        };
        let mut policy: Option<ReactionBatching> = wire::decode(&bytes)?;
        if let Some(policy) = &mut policy {
            policy.validate()?;
            if self.inner.context_enabled || !ExecutionContext::current().is_empty() {
                policy.max_bytes = policy
                    .max_bytes
                    .min(abi::MAX_MESSAGE_BYTES - telemetry_transport::CONTEXT_FRAME_OVERHEAD);
            }
        }
        Ok(policy)
    }
    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> anyhow::Result<()> {
        let contexts = inputs
            .iter()
            .map(|input| input.execution_context.clone())
            .collect::<Vec<_>>();
        let policy = self
            .batching()?
            .ok_or_else(|| anyhow::anyhow!("batching is disabled"))?;
        policy.validate_inputs(&inputs)?;
        let batch = inputs
            .iter()
            .map(|input| {
                wire::check_port(
                    &self.descriptor,
                    &input.port,
                    &input.envelope,
                    PortDirection::Input,
                )?;
                wire::Envelope::input(input, &self.codec)
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.inner
            .unit_inputs(
                abi::operation::HANDLE_BATCH,
                &wire::encode(&batch)?,
                &contexts,
            )
            .await
            .map_err(delivery_cause)
    }
    /// Exposed only for the input ports the factory metadata lists, which the
    /// plugin validated against its actual handlers at construction.
    fn snapshot_consumer(&mut self, port: &PortId) -> Option<&mut dyn SnapshotConsumer> {
        if self.metadata.capabilities.snapshot_inputs.contains(port) {
            Some(self)
        } else {
            None
        }
    }
    // INVARIANT: reaction role
    #[allow(clippy::expect_used)]
    fn completion(&self) -> ReactionCompletion {
        self.metadata.completion.expect("reaction role")
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        let scope = drasi_lib::observability::ExecutionScope::for_input(&input.execution_context);
        scope
            .scope(self.inner.unit_inputs(
                abi::operation::HANDLE,
                &self.input(&input)?,
                &[input.execution_context],
            ))
            .await
            .map_err(delivery_cause)
    }
}

/// A delivery that failed because the activation is closed or broke
/// the protocol cannot succeed by delivering the same input again, so it is
/// marked terminal for the activation; the graph fails the node instead of
/// retrying it.
fn delivery_cause(error: anyhow::Error) -> anyhow::Error {
    let closed = error.chain().any(|cause| {
        cause.downcast_ref::<Failure>().is_some_and(|failure| {
            matches!(failure.code, abi::status::CLOSED | abi::status::PROTOCOL)
        })
    });
    if closed {
        LifecycleError::terminal(error).into()
    } else {
        error
    }
}
#[async_trait]
impl SnapshotConsumer for PluginComponentProxy {
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.metadata
                .capabilities
                .snapshot_inputs
                .contains(&input.port),
            "reaction input {} does not support snapshot replacement",
            input.port
        );
        self.inner
            .unit_inputs(
                abi::operation::SNAPSHOT,
                &self.input(&input)?,
                &[input.execution_context],
            )
            .await
    }
}
#[async_trait]
impl Service for PluginComponentProxy {
    async fn run(&mut self) -> anyhow::Result<()> {
        self.inner.unit(abi::operation::RUN, &[]).await
    }
}
/// Waits on the plugin's independent WORKER_FAILURE operation while the graph
/// processes the component.
pub(super) struct PluginWorkerFailures(pub(super) Arc<RemoteComponent>);
#[async_trait]
impl WorkerFailures for PluginWorkerFailures {
    async fn wait(&self) -> anyhow::Error {
        match self.0.unit(abi::operation::WORKER_FAILURE, &[]).await {
            Err(error) if !no_worker_failure(&error) => error,
            // No activation (CLOSED), an ended wait or an unexpected success
            // reports nothing; the next processing operation waits again.
            _ => std::future::pending().await,
        }
    }
}
fn no_worker_failure(error: &anyhow::Error) -> bool {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<Failure>())
        .is_some_and(|failure| {
            matches!(
                failure.code,
                abi::status::CLOSED | abi::status::CANCELLED | abi::status::UNSUPPORTED
            )
        })
}
struct PluginWakeup(Arc<RemoteComponent>);
#[async_trait]
impl WakeupSource for PluginWakeup {
    async fn wait(&self) -> anyhow::Result<()> {
        self.0.unit(abi::operation::WAKE_WAIT, &[]).await
    }
    async fn has_pending(&self) -> anyhow::Result<bool> {
        wire::decode(&self.0.call(abi::operation::WAKE_PENDING, &[]).await?)
    }
}

pub(super) struct PluginTransactionalProxy {
    component: PluginComponentProxy,
    input: Arc<Schema>,
    output: Arc<Schema>,
}
#[async_trait]
impl Component for PluginTransactionalProxy {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        self.component.description()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        self.component.descriptor()
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        self.component.configuration()
    }
    fn output_readers(&self) -> OutputReaders {
        self.component.output_readers()
    }
    fn worker_failures(&self) -> Option<Arc<dyn WorkerFailures>> {
        self.component.worker_failures()
    }
    async fn initialize(&mut self, context: &InitializeContext) -> anyhow::Result<()> {
        self.component.initialize(context).await
    }
    async fn start(&mut self, context: &StartContext) -> anyhow::Result<()> {
        self.component.start(context).await
    }
    async fn stop(&mut self, context: &StopContext) -> anyhow::Result<()> {
        self.component.stop(context).await
    }
    async fn pause(&mut self, context: &PauseContext) -> anyhow::Result<()> {
        self.component.pause(context).await
    }
    async fn resume(&mut self, context: &ResumeContext) -> anyhow::Result<()> {
        self.component.resume(context).await
    }
    async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
        self.component.dispose(context).await
    }
    fn management(&self) -> Option<&dyn ComponentManagement> {
        self.component.management()
    }
    fn management_mut(&mut self) -> Option<&mut dyn ComponentManagement> {
        self.component.management_mut()
    }
}
#[async_trait]
impl Transformer for PluginTransactionalProxy {
    fn processing_context(&self) -> Option<ExecutionContext> {
        self.component.processing_context()
    }

    fn observes_input(&self, input: &InputEnvelope) -> bool {
        self.component.observes_input(input)
    }

    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.component.transform(input).await
    }
    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        self.component.delivery_completed(outputs).await
    }
}
#[async_trait]
impl TransactionalTransformer for PluginTransactionalProxy {
    fn transaction_input_schema(&self) -> Arc<Schema> {
        self.input.clone()
    }
    fn transaction_output_schema(&self) -> Arc<Schema> {
        self.output.clone()
    }
    async fn transform_in_transaction(
        &self,
        input: ChangeEnvelope,
        context: &TransactionContext<'_>,
    ) -> anyhow::Result<ChangeEnvelope> {
        anyhow::ensure!(
            context.step_id() == self.component.descriptor.id(),
            "transaction step identity mismatch"
        );
        anyhow::ensure!(
            input.changes().schema() == self.input.descriptor(),
            "transaction input schema mismatch"
        );
        let output = super::proxy::transaction::run(&self.component, input, context).await?;
        anyhow::ensure!(
            output.changes().schema() == self.output.descriptor(),
            "transaction output schema mismatch"
        );
        Ok(output)
    }
}
