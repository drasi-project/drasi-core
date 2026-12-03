// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{
    abi::bootstrap_coordination::*,
    bootstrap::coordination::{SourceBootstrapLiveProgress, SourceBootstrapProgress},
    PluginSourceBootstrapCoordinator,
};
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_contracts::{
    BootstrapPreparation, BootstrapSnapshot, BootstrapState, BootstrapWatermark, ComponentId,
};
use std::{
    collections::BTreeMap,
    pin::Pin,
    sync::Mutex,
    task::{Context, Poll},
};

pub(super) static EXTENSION: PluginBootstrapCoordination = PluginBootstrapCoordination {
    header: Header::new::<PluginBootstrapCoordination>(),
    bootstrap_factory: Some(bootstrap_factory),
    create: Some(create),
    create_bootstrap: Some(create_bootstrap),
};

struct Lifecycle {
    retiring: bool,
    source: Option<Arc<SourceState>>,
    providers: BTreeMap<ComponentId, Arc<ProviderState>>,
}

struct SourceState {
    released: AtomicBool,
    cleanup_required: AtomicBool,
}

struct ProviderState {
    stopped: AtomicBool,
    retired: AtomicBool,
}

pub(super) struct Coordinator {
    execution_scope: crate::telemetry::ExecutionScope,
    plugin: Arc<PluginState>,
    index: usize,
    request: CreateRequest,
    progress: SourceBootstrapProgress,
    engine: Arc<dyn PluginSourceBootstrapCoordinator>,
    lifecycle: Mutex<Lifecycle>,
    stopping: AtomicBool,
    stopped: AtomicBool,
    damaged: Arc<transport::PanicState>,
}

impl Coordinator {
    fn active(&self) -> Result<std::sync::MutexGuard<'_, Lifecycle>, Failure> {
        if self.damaged.is_damaged() {
            return Err(Failure::panicked());
        }
        let state = self
            .lifecycle
            .lock_checked("bootstrap coordinator lifecycle")
            .map_err(|poisoned| Failure::protocol(poisoned.to_string()))?;
        if state.retiring {
            return Err(Failure::closed());
        }
        Ok(state)
    }

    pub(super) fn check_active(&self) -> anyhow::Result<()> {
        drop(self.active()?);
        Ok(())
    }

    fn invoke<T>(&self, operation: impl FnOnce() -> anyhow::Result<T>) -> Result<T, Failure> {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if crate::telemetry::ExecutionScope::current_plugin_telemetry().is_some() {
                operation()
            } else {
                self.execution_scope.in_scope(operation)
            }
        })) {
            Ok(result) => result.map_err(Failure::from),
            Err(_) => {
                self.damaged.quarantine();
                Err(Failure::panicked())
            }
        }
    }

    /// Returns the progress a query's session reads. A coordinator created with its
    /// source's own port view serves any subscriber with the subscriber's
    /// actual progress, which the host passes when it opens the session.
    unsafe fn member(
        &self,
        query: &ComponentId,
        progress: *const abi::recovery::SourceProgress,
    ) -> Result<SourceProgressView, Failure> {
        let SourceBootstrapProgress::Single(reader) = &self.progress;
        if reader.component_id() == query {
            return Ok(reader.clone());
        }
        if reader.component_id() == &self.request.id && !progress.is_null() {
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            let subscriber = unsafe { crate::HostSourceProgress::from_borrowed(progress) }
                .map_err(Failure::from)?
                .reader();
            if subscriber.graph_id() == reader.graph_id() && subscriber.component_id() == query {
                return Ok(subscriber);
            }
        }
        Err(Failure::protocol(
            "query is not a subscriber of the bootstrap coordinator's source",
        ))
    }
}

pub(super) struct SourceLease {
    owner: Arc<Coordinator>,
    state: Arc<SourceState>,
}

impl SourceLease {
    pub(super) fn check_active(&self) -> anyhow::Result<()> {
        self.owner.check_active()
    }

    pub(super) fn starting(&self) -> anyhow::Result<()> {
        self.check_active()?;
        self.state
            .cleanup_required
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                anyhow::anyhow!("coordinated source requires successful cleanup before restart")
            })?;
        Ok(())
    }

    pub(super) fn stopping(&self) {
        self.state.cleanup_required.store(true, Ordering::Release);
    }

    pub(super) fn stopped(&self) {
        self.state.cleanup_required.store(false, Ordering::Release);
    }

    pub(super) fn create_source(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        live: SourceBootstrapLiveProgress,
    ) -> anyhow::Result<CreatedComponent> {
        let _state = self.owner.active()?;
        let SourceBootstrapProgress::Single(expected) = &self.owner.progress;
        let SourceBootstrapLiveProgress::Single(actual) = &live;
        anyhow::ensure!(
            expected.graph_id() == actual.graph_id()
                && expected.component_id() == actual.component_id(),
            "live source progress does not match its bootstrap owner"
        );
        self.owner
            .invoke(|| self.owner.engine.create_source(request, control, live))
            .map_err(Into::into)
    }
}

impl Drop for SourceLease {
    fn drop(&mut self) {
        self.state.released.store(true, Ordering::Release);
    }
}

struct ProviderLease {
    owner: Arc<Coordinator>,
    state: Arc<ProviderState>,
}

impl ProviderLease {
    fn check(&self, begin: bool) -> anyhow::Result<()> {
        let _state = self.owner.active()?;
        anyhow::ensure!(
            !self.state.retired.load(Ordering::Acquire),
            "paired bootstrap provider was replaced"
        );
        if begin {
            self.state.stopped.store(false, Ordering::Release);
        }
        Ok(())
    }
}

struct Provider {
    inner: Arc<dyn crate::DurableBootstrapProvider>,
    lease: Arc<ProviderLease>,
}

impl Provider {
    fn active(&self) -> anyhow::Result<()> {
        self.lease.check(false)
    }

    fn wrap(&self, mut snapshot: BootstrapSnapshot) -> BootstrapSnapshot {
        snapshot.changes = Box::pin(PairedStream {
            inner: snapshot.changes,
            lease: self.lease.clone(),
            failed: false,
        });
        snapshot
    }
}

#[async_trait]
impl crate::DurableBootstrapProvider for Provider {
    fn validate_subscriber_scope(
        &self,
        instance: &str,
        graph: &str,
        query: &ComponentId,
    ) -> anyhow::Result<()> {
        self.active()?;
        self.inner.validate_subscriber_scope(instance, graph, query)
    }
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        self.inner.recovery_reader()
    }
    async fn stop(&self) -> anyhow::Result<()> {
        {
            let _state = self
                .lease
                .owner
                .lifecycle
                .lock_checked("bootstrap coordinator lifecycle")?;
            if self.lease.state.retired.load(Ordering::Acquire) {
                return Ok(());
            }
            self.lease.state.stopped.store(false, Ordering::Release);
        }
        self.inner.stop().await?;
        self.lease.state.stopped.store(true, Ordering::Release);
        Ok(())
    }
    async fn prepare(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapPreparation> {
        self.lease.check(true)?;
        let result = self.inner.prepare(state).await?;
        self.active()?;
        Ok(result)
    }
    fn has_pending_snapshot(&self) -> anyhow::Result<bool> {
        self.active()?;
        self.inner.has_pending_snapshot()
    }
    async fn snapshot(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapSnapshot> {
        self.lease.check(true)?;
        let snapshot = self.inner.snapshot(state).await?;
        self.active()?;
        Ok(self.wrap(snapshot))
    }
    async fn complete_snapshot(&self) -> anyhow::Result<Vec<BootstrapWatermark>> {
        self.lease.check(true)?;
        let result = self.inner.complete_snapshot().await?;
        self.active()?;
        Ok(result)
    }
    fn completion_state(&self) -> anyhow::Result<Option<bytes::Bytes>> {
        self.active()?;
        self.inner.completion_state()
    }
}

struct PairedStream {
    inner: Pin<
        Box<dyn futures::Stream<Item = anyhow::Result<drasi_contracts::ChangeEnvelope>> + Send>,
    >,
    lease: Arc<ProviderLease>,
    failed: bool,
}

impl futures::Stream for PairedStream {
    type Item = anyhow::Result<drasi_contracts::ChangeEnvelope>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.failed {
            return Poll::Ready(None);
        }
        if let Err(error) = self.lease.check(false) {
            self.failed = true;
            return Poll::Ready(Some(Err(error)));
        }
        self.inner.as_mut().poll_next(cx)
    }
}

unsafe extern "C" fn bootstrap_factory(raw: *mut c_void, index: u32) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let plugin = unsafe { state_ref::<Arc<PluginState>>(raw)? };
        // The declared pairing selects creation through a source coordinator.
        let metadata = plugin
            .definition
            .bootstrap_metadata
            .get(index as usize)
            .ok_or_else(|| Failure::protocol("unknown paired bootstrap factory"))?;
        wire::encode(&metadata.pairing.is_some()).map_err(Failure::from)
    })
}

unsafe fn progress(
    raw: *const BootstrapProgress,
    request: &CreateRequest,
) -> anyhow::Result<SourceBootstrapProgress> {
    // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
    // unaligned pointers and reads only the header until it matches.
    let raw = unsafe { transport::checked_table(raw)? };
    let scope = request
        .scope
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("bootstrap coordinator requires graph scope"))?;
    anyhow::ensure!(
        !raw.single.is_null(),
        "bootstrap coordinator requires its single progress owner"
    );
    // SAFETY: the other side supplied this pointer for the binding, and the ABI requires it to
    // obey that table's contract (the callee's `# Safety`).
    let reader = unsafe { crate::HostSourceProgress::from_borrowed(raw.single)? }.reader();
    anyhow::ensure!(
        reader.graph_id() == scope.graph_id,
        "bootstrap progress belongs to another graph"
    );
    Ok(SourceBootstrapProgress::Single(reader))
}

unsafe extern "C" fn create(
    raw: *mut c_void,
    input: BorrowedBytes,
    readers: *const BootstrapProgress,
    out: *mut BootstrapCoordinatorHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let factory = unsafe { state_ref::<FactoryState>(raw)? };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let request: CreateRequest =
            crate::providers::activation_credentials::decode_create_request(unsafe {
                transport::borrowed_bytes(input, abi::bootstrap::MAX_CONTROL_BYTES)?
            })
            .map_err(Failure::from)?;
        let metadata = &factory.plugin.definition.metadata.factories[factory.index];
        let implementation = &factory.plugin.definition.factories[factory.index];
        let construct = || -> anyhow::Result<Arc<Coordinator>> {
            let services = &metadata.capabilities.services;
            let coordination = implementation
                .bootstrap_coordination()
                .filter(|_| services.bootstrap_coordination)
                .ok_or_else(|| {
                    anyhow::anyhow!("factory does not declare bootstrap coordination")
                })?;
            anyhow::ensure!(
                request.implementation == metadata.implementation
                    && request.configuration_version == metadata.configuration_version,
                "source/bootstrap coordinator factory mismatch"
            );
            validate_create_request(factory, &request)?;
            // SAFETY: the arguments are the ones the ABI passed to this callback, so the
            // callee's `# Safety` contract is this callback's own.
            let readers = unsafe { progress(readers, &request)? };
            anyhow::ensure!(
                services.source_progress,
                "source/bootstrap coordinator progress mode mismatch"
            );
            let engine = coordination.create_bootstrap_coordinator(&request, readers.clone())?;
            Ok(Arc::new(Coordinator {
                execution_scope: crate::telemetry::ExecutionScope::capture()
                    .with_context(Default::default()),
                plugin: factory.plugin.clone(),
                index: factory.index,
                request,
                progress: readers,
                engine,
                lifecycle: Mutex::new(Lifecycle {
                    retiring: false,
                    source: None,
                    providers: BTreeMap::new(),
                }),
                stopping: AtomicBool::new(false),
                stopped: AtomicBool::new(false),
                damaged: Arc::new(transport::PanicState::default()),
            }))
        };
        let coordinator = construct().map_err(Failure::from)?;
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe {
            transport::write_out(
                out,
                BootstrapCoordinatorHandle {
                    state: Arc::into_raw(coordinator).cast_mut().cast(),
                    vtable: &VTABLE,
                },
            )
        }
    })
}

pub(super) unsafe fn source_lease(
    raw: *const BootstrapCoordinatorHandle,
    factory: &FactoryState,
    request: &CreateRequest,
) -> anyhow::Result<SourceLease> {
    anyhow::ensure!(
        !raw.is_null()
            && (raw as usize).is_multiple_of(std::mem::align_of::<BootstrapCoordinatorHandle>()),
        "missing or misaligned source/bootstrap coordinator"
    );
    // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's `#
    // Safety` contract is this callback's own.
    let raw = unsafe { &*raw };
    anyhow::ensure!(
        std::ptr::eq(raw.vtable, &VTABLE) && !raw.state.is_null(),
        "source/bootstrap coordinator belongs to another producer"
    );
    // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's `#
    // Safety` contract is this callback's own.
    let owner = unsafe { clone_owner(raw.state)? };
    let mut lifecycle = owner.active()?;
    anyhow::ensure!(
        Arc::ptr_eq(&owner.plugin, &factory.plugin)
            && owner.index == factory.index
            && owner.request.id == request.id
            && owner.request.implementation == request.implementation
            && owner.request.configuration_version == request.configuration_version
            && owner.request.configuration == request.configuration
            && owner.request.activation_credentials_bound == request.activation_credentials_bound
            && owner.request.update_directive == request.update_directive
            && owner
                .request
                .scope
                .as_ref()
                .zip(request.scope.as_ref())
                .is_some_and(|(a, b)| {
                    a.instance_id == b.instance_id && a.graph_id == b.graph_id
                }),
        "source does not match its actual retained bootstrap coordinator"
    );
    if let Some(previous) = &lifecycle.source {
        anyhow::ensure!(
            previous.released.load(Ordering::Acquire)
                && !previous.cleanup_required.load(Ordering::Acquire),
            "previous coordinated source remains owned or requires successful cleanup"
        );
    }
    let state = Arc::new(SourceState {
        released: AtomicBool::new(false),
        cleanup_required: AtomicBool::new(false),
    });
    lifecycle.source = Some(state.clone());
    Ok(SourceLease {
        owner: owner.clone(),
        state,
    })
}

static VTABLE: BootstrapCoordinatorVtable = BootstrapCoordinatorVtable {
    header: Header::new::<BootstrapCoordinatorVtable>(),
    retain: Some(retain),
    release: Some(release),
    describe: Some(describe),
    open: Some(open),
    stop: Some(stop),
};

unsafe fn clone_owner(raw: *mut c_void) -> Result<Arc<Coordinator>, Failure> {
    crate::bootstrap::coordination::require_context(raw)?;
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    unsafe {
        Arc::increment_strong_count(raw.cast::<Coordinator>());
        Ok(Arc::from_raw(raw.cast::<Coordinator>()))
    }
}
unsafe extern "C" fn retain(raw: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe { Arc::increment_strong_count(raw.cast::<Coordinator>()) });
}
unsafe extern "C" fn release(raw: *mut c_void) {
    // SAFETY: the pointer came from `Arc::into_raw` on this side, and the ABI releases it
    // exactly once.
    transport::drop_boundary(|| unsafe { drop(Arc::from_raw(raw.cast::<Coordinator>())) });
}
unsafe extern "C" fn describe(raw: *mut c_void) -> Reply {
    transport::reply_boundary(|| {
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        let owner = unsafe { clone_owner(raw)? };
        drop(owner.active()?);
        crate::bootstrap::encode(&crate::CoordinatorDescription {
            source: owner.request.clone(),
            protocol: owner.engine.protocol(),
            catch_up: owner.engine.catches_up(),
        })
        .map_err(Failure::from)
    })
}
unsafe extern "C" fn open(
    raw: *mut c_void,
    query: BorrowedBytes,
    progress: *const abi::recovery::SourceProgress,
    out: *mut abi::bootstrap::BootstrapHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        let owner = unsafe { clone_owner(raw)? };
        let crate::SourceBootstrapOpen {
            query,
            labels,
            catch_up_after,
            // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
            // `# Safety` contract is this callback's own.
        } = unsafe { crate::bootstrap::coordination::decode_open(query)? };
        let mut lifecycle = owner.active()?;
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        let reader = unsafe { owner.member(&query, progress)? };
        if let Some(previous) = lifecycle.providers.get(&query) {
            if !previous.stopped.load(Ordering::Acquire) {
                return Err(Failure::protocol(
                    "query already owns an active paired bootstrap provider",
                ));
            }
        }
        let scope = owner
            .request
            .scope
            .as_ref()
            .ok_or_else(|| Failure::protocol("paired bootstrap request has no scope"))?;
        let inner = owner.invoke(|| {
            let inner = match &catch_up_after {
                Some(after) => {
                    owner
                        .engine
                        .open_catch_up(&query, reader.clone(), labels.as_ref(), after)?
                }
                None => owner.engine.open(&query, reader.clone(), labels.as_ref())?,
            };
            anyhow::ensure!(
                inner
                    .recovery_reader()
                    .is_some_and(|actual| actual.same_owner(&reader)),
                "paired bootstrap did not retain its actual member reader"
            );
            inner.validate_subscriber_scope(&scope.instance_id, &scope.graph_id, &query)?;
            Ok(inner)
        })?;
        let state = Arc::new(ProviderState {
            stopped: AtomicBool::new(false),
            retired: AtomicBool::new(false),
        });
        if let Some(previous) = lifecycle.providers.insert(query, state.clone()) {
            previous.retired.store(true, Ordering::Release);
        }
        let lease = Arc::new(ProviderLease {
            owner: owner.clone(),
            state,
        });
        let provider = Arc::new(Provider { inner, lease });
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe {
            transport::write_out(
                out,
                crate::bootstrap::export_provider(
                    crate::PluginBootstrapProvider::Durable(provider),
                    owner.plugin.codec.clone(),
                    Some(reader),
                    owner.plugin.io.clone(),
                ),
            )
        }
    })
}

struct StopGuard(Arc<Coordinator>);
impl Drop for StopGuard {
    fn drop(&mut self) {
        self.0.stopping.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn stop(raw: *mut c_void, out: *mut abi::OperationHandle) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the arguments are the ones the ABI passed to this callback, so the callee's
        // `# Safety` contract is this callback's own.
        let owner = unsafe { clone_owner(raw)? };
        owner
            .stopping
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                Failure::new(
                    abi::status::BUSY,
                    "bootstrap coordinator stop is already active",
                )
            })?;
        let guard = StopGuard(owner.clone());
        owner.lifecycle.lock_recover().retiring = true;
        let runtime = owner.plugin.io.runtime()?;
        let damaged = owner.damaged.clone();
        let scope = owner.execution_scope.has_plugin_telemetry().then(|| {
            owner
                .execution_scope
                .with_context(crate::telemetry::ExecutionContext::current())
        });
        let operation = crate::transport::telemetry::export_operation(
            async move {
                let _guard = guard;
                if !owner.stopped.load(Ordering::Acquire) {
                    owner.engine.stop().await.map_err(Failure::from)?;
                    owner.stopped.store(true, Ordering::Release);
                }
                Ok(Vec::new())
            },
            Some(runtime),
            damaged,
            true,
            scope,
        );
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, operation) }
    })
}

unsafe extern "C" fn create_bootstrap(
    raw: *mut c_void,
    index: u32,
    input: BorrowedBytes,
    source: *const SourceBootstrap,
    out: *mut abi::bootstrap::BootstrapHandle,
) -> Status {
    transport::status_boundary(|| {
        require_output(out)?;
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let plugin = unsafe { state_ref::<Arc<PluginState>>(raw)? };
        let factory = plugin
            .definition
            .bootstrap_factories
            .get(index as usize)
            .ok_or_else(|| Failure::protocol("unknown paired bootstrap factory"))?;
        let metadata = &plugin.definition.bootstrap_metadata[index as usize];
        let Some(pairing) = metadata.pairing.as_ref() else {
            return Err(Failure::protocol(
                "bootstrap factory did not declare source pairing",
            ));
        };
        // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
        // `borrowed_bytes` enforces the size bound.
        let crate::BootstrapCreateRequest { request, session } = crate::bootstrap::decode(unsafe {
            transport::borrowed_bytes(input, abi::bootstrap::MAX_CONTROL_BYTES)?
        })
        .map_err(Failure::from)?;
        metadata.validate_request(&request).map_err(Failure::from)?;
        session.validate().map_err(Failure::from)?;
        super::bootstrap_description(factory.as_ref(), metadata, &request.configuration)
            .map_err(Failure::from)?;
        if !metadata.source_progress {
            return Err(Failure::protocol(
                "paired bootstrap requires its actual query progress",
            ));
        }
        // SAFETY: the other side supplied this pointer for the binding, and the ABI requires it
        // to obey that table's contract (the callee's `# Safety`).
        let source = unsafe { crate::SourceBootstrapPairing::from_borrowed(source)? };
        let binding = source.metadata();
        if binding.query != request.id || binding.source == request.id {
            return Err(Failure::protocol("paired bootstrap scope/query mismatch"));
        }
        if &binding.protocol != pairing {
            return Err(Failure::protocol(
                "paired source does not coordinate the provider's declared protocol",
            ));
        }
        let provider = factory
            .create_with_source_bootstrap(&request, source)
            .map_err(Failure::from)?;
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, provider.into_raw()) }
    })
}
