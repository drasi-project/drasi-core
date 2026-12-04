// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

pub(crate) mod consumer;
pub(crate) mod coordination;
pub(crate) mod node;

use super::{
    library::PluginOwner,
    proxy::transaction::{RequestHandler, RequestScope},
    services::progress::ProgressBinding,
};
use anyhow::Context as _;
use async_trait::async_trait;
use bytes::Bytes;
use drasi_contracts::sync::MutexExt;
use drasi_lib::graph::{
    BinaryEnvelopeCodec, BootstrapPreparation, BootstrapRetirement, BootstrapSnapshot,
    BootstrapState, BootstrapWatermark, ChangeEnvelope, ComponentId, QuerySourceProgress,
    SubscriberBootstrapProvider,
};
use drasi_plugin_abi::{self as abi, bootstrap::*};
use drasi_plugin_sdk::{
    __host::bootstrap::{self as wire, BootstrapFactoryMetadata, StateBytes},
    __host::transport::{checked_table, take_reply, take_status, OperationFuture, ReceivedBytes},
    wire::CreateRequest,
    wire::Scope,
    BootstrapCreateRequest, BootstrapLabels, BootstrapOutputDescription, BootstrapSession,
};
use serde::de::DeserializeOwned;
use std::{
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll},
};
use tokio_stream::Stream;

const IDLE: u8 = 0;
const CALLING: u8 = 1;
const HELD: u8 = 2;
const RETIRED: u8 = 3;

/// Immutable factory discovery from the existing loaded-plugin registry.
pub type PluginBootstrapFactories = std::collections::BTreeMap<
    drasi_lib::graph::ImplementationIdentity,
    Arc<PluginBootstrapFactory>,
>;

pub struct PluginBootstrapFactory {
    telemetry: Option<abi::telemetry::PluginTelemetry>,
    metadata: BootstrapFactoryMetadata,
    index: u32,
    extension: PluginBootstrap,
    plugin: Arc<PluginOwner>,
    codec: Arc<BinaryEnvelopeCodec>,
    coordination: Option<abi::bootstrap_coordination::PluginBootstrapCoordination>,
}
impl PluginBootstrapFactory {
    pub(super) fn new(
        metadata: BootstrapFactoryMetadata,
        index: u32,
        extension: PluginBootstrap,
        plugin: Arc<PluginOwner>,
        codec: Arc<BinaryEnvelopeCodec>,
    ) -> Self {
        Self {
            telemetry: None,
            metadata,
            index,
            extension,
            plugin,
            codec,
            coordination: None,
        }
    }
    pub fn metadata(&self) -> &BootstrapFactoryMetadata {
        &self.metadata
    }
    /// A paired factory's library must export source coordination, and only
    /// a paired factory is created through it.
    pub(super) fn with_coordination(
        mut self,
        extension: Option<abi::bootstrap_coordination::PluginBootstrapCoordination>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            self.metadata.pairing.is_none() || extension.is_some(),
            "paired bootstrap factory requires its library's source coordination"
        );
        self.coordination = extension.filter(|_| self.metadata.pairing.is_some());
        Ok(self)
    }
    /// Bind the shared telemetry scope when the library's table advertises
    /// spans, logs or metrics.
    pub(super) fn with_telemetry(mut self, telemetry: abi::telemetry::PluginTelemetry) -> Self {
        use abi::telemetry::{LOGS, METRICS, SPANS};
        self.telemetry =
            (telemetry.capabilities & (SPANS | LOGS | METRICS) != 0).then_some(telemetry);
        self
    }

    /// Whether the factory's providers are opened from a paired source's
    /// coordinator (declared by `BootstrapFactoryMetadata::pairing`).
    pub fn requires_source_bootstrap(&self) -> bool {
        self.metadata.pairing.is_some()
    }
    /// The plugin's pure declaration of the provider's bootstrap output for
    /// one configuration, forwarded unchanged to the graph.
    pub fn describe(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<BootstrapOutputDescription> {
        self.metadata.configuration.validate(configuration)?;
        let bytes = wire::encode(configuration)?;
        let describe = self
            .extension
            .describe
            .ok_or_else(|| anyhow::anyhow!("bootstrap factory has no describer"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        let reply = unsafe {
            take_reply(describe(
                self.plugin.state(),
                self.index,
                abi::BorrowedBytes::new(&bytes),
            ))?
        };
        let description: BootstrapOutputDescription = wire::decode(&reply)?;
        self.metadata.validate_description(&description)?;
        Ok(description)
    }
    /// Construct an unpaired provider outside the graph. `session` states
    /// what the graph relation would: the served source and stream for a
    /// provider declaring the served-source namespace, and the requesting
    /// query's labels.
    pub fn create_provider(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Option<Scope>,
        progress: Option<Arc<QuerySourceProgress>>,
        session: BootstrapSession,
    ) -> anyhow::Result<Arc<PluginBootstrapProxy>> {
        self.create_bound_provider(id, configuration, scope, progress, None, None, session)
    }
    /// Construct a provider bound to the named component's actual host scope.
    pub fn create_subscriber_provider(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        progress: Option<Arc<QuerySourceProgress>>,
        session: BootstrapSession,
    ) -> anyhow::Result<Arc<PluginBootstrapProxy>> {
        let subscriber_scope = Some((scope.clone(), id.clone()));
        self.create_bound_provider(
            id,
            configuration,
            Some(scope),
            progress,
            subscriber_scope,
            None,
            session,
        )
    }
    /// Construct a paired provider, opened from `source`'s coordinator, for
    /// the query `id` reading `labels`.
    pub fn create_paired_subscriber_provider(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        progress: Arc<QuerySourceProgress>,
        source: Arc<super::PluginSourceBootstrapResource>,
        labels: Option<BootstrapLabels>,
    ) -> anyhow::Result<Arc<PluginBootstrapProxy>> {
        self.create_paired_catch_up_provider(
            id,
            configuration,
            scope,
            progress,
            source,
            labels,
            None,
        )
    }

    /// A paired provider for one session. With `catch_up_after`, it answers
    /// that catch-up request: the source's changes after the query's saved
    /// position, from the source's own history.
    #[allow(clippy::too_many_arguments)]
    pub fn create_paired_catch_up_provider(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Scope,
        progress: Arc<QuerySourceProgress>,
        source: Arc<super::PluginSourceBootstrapResource>,
        labels: Option<BootstrapLabels>,
        catch_up_after: Option<drasi_contracts::SourceCatchUp>,
    ) -> anyhow::Result<Arc<PluginBootstrapProxy>> {
        let subscriber_scope = Some((scope.clone(), id.clone()));
        self.create_bound_provider(
            id,
            configuration,
            Some(scope),
            Some(progress),
            subscriber_scope,
            Some((source, catch_up_after)),
            BootstrapSession::new(None, labels),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn create_bound_provider(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
        scope: Option<Scope>,
        progress: Option<Arc<QuerySourceProgress>>,
        subscriber_scope: Option<(Scope, ComponentId)>,
        source: Option<(
            Arc<super::PluginSourceBootstrapResource>,
            Option<drasi_contracts::SourceCatchUp>,
        )>,
        session: BootstrapSession,
    ) -> anyhow::Result<Arc<PluginBootstrapProxy>> {
        session.validate()?;
        let (source, catch_up_after) = match source {
            Some((source, after)) => (Some(source), after),
            None => (None, None),
        };
        let catch_up = catch_up_after.is_some();
        let request = CreateRequest {
            inputs: Vec::new(),
            activation_credentials_bound: false,
            update_directive: None,
            id,
            configuration,
            scope,
            implementation: self.metadata.implementation.clone(),
            configuration_version: self.metadata.configuration_version,
        };
        self.metadata.validate_request(&request)?;
        anyhow::ensure!(
            source.is_some() == self.requires_source_bootstrap(),
            "bootstrap source coordinator binding mismatch"
        );
        if let (Some(source), Some(pairing)) = (&source, &self.metadata.pairing) {
            anyhow::ensure!(
                source.protocol() == pairing,
                "paired bootstrap requires source coordination {pairing}, but source '{}' coordinates {}",
                source.source(),
                source.protocol()
            );
        }
        anyhow::ensure!(
            self.metadata.source_progress == progress.is_some(),
            "bootstrap source progress binding mismatch"
        );
        if let Some(progress) = &progress {
            let scope = request
                .scope
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("bootstrap progress requires graph scope"))?;
            anyhow::ensure!(
                progress.graph_id() == scope.graph_id,
                "bootstrap progress belongs to another graph"
            );
        }
        let binding = progress
            .as_ref()
            .filter(|_| source.is_none())
            .map(ProgressBinding::new);
        let table = binding.as_ref().map(ProgressBinding::table);
        let labels = session.labels.clone();
        let bytes = wire::encode(&BootstrapCreateRequest {
            request: request.clone(),
            session,
        })?;
        let mut raw = BootstrapHandle::null();
        let pairing = source
            .as_ref()
            .map(|source| {
                source.bind_query_after(
                    &request.id,
                    request.scope.as_ref().context("paired scope")?,
                    progress.as_ref().context("paired progress")?,
                    labels.clone(),
                    catch_up_after.clone(),
                )
            })
            .transpose()?;
        let telemetry_binding = super::telemetry::PluginTelemetryBinding::capture(
            self.telemetry,
            self.metadata.implementation.name.as_ref(),
        )?;
        super::telemetry::scope(telemetry_binding.as_ref(), || {
            // SAFETY: the coordination and factory tables were validated when the plugin was
            // loaded and stay valid while it is pinned; the call follows their ABI contract.
            unsafe {
                if let Some(pairing) = &pairing {
                    take_status(self
                        .coordination
                        .context("paired")?
                        .create_bootstrap
                        .context("plugin coordination table lacks create_bootstrap")?(
                        self.plugin.state(),
                        self.index,
                        abi::BorrowedBytes::new(&bytes),
                        &pairing.table(),
                        &mut raw,
                    ))?;
                } else {
                    take_status(self.extension.create.context(
                        "plugin callback table lacks an entry it was validated to have",
                    )?(
                        self.plugin.state(),
                        self.index,
                        abi::BorrowedBytes::new(&bytes),
                        table.as_ref().map_or(std::ptr::null(), |table| table),
                        &mut raw,
                    ))?;
                }
            }
            Ok(())
        })?;
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let vtable = unsafe { checked_table(raw.vtable)? };
        anyhow::ensure!(
            !raw.state.is_null()
                && vtable.release.is_some()
                && vtable.begin.is_some()
                && vtable.cancel_snapshot.is_some(),
            "incomplete bootstrap provider table"
        );
        Ok(Arc::new(PluginBootstrapProxy {
            inner: Arc::new(Remote {
                raw,
                _telemetry: telemetry_binding,
                _plugin: self.plugin.clone(),
                progress,
                _binding: binding,
                pairing,
                cleanup_required: AtomicBool::new(false),
                current_snapshot: AtomicU64::new(0),
                lifecycle: AtomicU8::new(IDLE),
                stopped: AtomicBool::new(false),
            }),
            codec: self.codec.clone(),
            pending: Mutex::new(None),
            completion: Mutex::new(None),
            stopping: tokio::sync::Mutex::new(None),
            subscriber_scope,
            catch_up,
        }))
    }
}

struct Remote {
    raw: BootstrapHandle,
    _telemetry: Option<super::telemetry::PluginTelemetryBinding>,
    _plugin: Arc<PluginOwner>,
    progress: Option<Arc<QuerySourceProgress>>,
    _binding: Option<ProgressBinding>,
    pairing: Option<super::bootstrap::coordination::SourceBootstrapBinding>,
    cleanup_required: AtomicBool,
    current_snapshot: AtomicU64,
    lifecycle: AtomicU8,
    stopped: AtomicBool,
}
// SAFETY: Only the producer dereferences its handle; independent cancellation is
// thread-safe, and begin rejects overlapping data/lifecycle operations.
unsafe impl Send for Remote {}
// SAFETY: as for `Send` above.
unsafe impl Sync for Remote {}
impl Remote {
    fn revoke_bindings(&self) {
        if let Some(binding) = &self._binding {
            binding.revoke();
        }
        if let Some(pairing) = &self.pairing {
            pairing.revoke();
        }
    }

    fn table(&self) -> &BootstrapVtable {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { &*self.raw.vtable }
    }
    fn begin(
        &self,
        code: u32,
        generation: u64,
        state: Option<&abi::bootstrap::BootstrapState>,
    ) -> anyhow::Result<OperationFuture> {
        anyhow::ensure!(
            self.lifecycle.load(Ordering::Acquire) != RETIRED,
            "bootstrap resource is retired"
        );
        anyhow::ensure!(
            code == STOP || !self.cleanup_required.load(Ordering::Acquire),
            "bootstrap requires cleanup before reuse"
        );
        self.stopped.store(false, Ordering::Release);
        let mut raw = abi::OperationHandle::null();
        super::telemetry::scope(self._telemetry.as_ref(), || {
            // SAFETY: the table was checked when the handle was adopted and stays valid while
            // the handle is owned.
            unsafe {
                take_status(self.table().begin.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(
                    self.raw.state,
                    code,
                    generation,
                    state.map_or(std::ptr::null(), |state| state),
                    &mut raw,
                ))
                .map_err(super::proxy::plugin_operation_cause)?;
            }
            Ok(())
        })?;
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe { OperationFuture::new(raw).map_err(super::proxy::plugin_operation_cause) }
    }
    fn cancel(&self) {
        self.cancel_snapshot(0);
    }
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn cancel_snapshot(&self, generation: u64) {
        if generation != 0 && generation != self.current_snapshot.load(Ordering::Acquire) {
            return;
        }
        self.cleanup_required.store(true, Ordering::Release);
        self.current_snapshot.store(0, Ordering::Release);
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        if let Err(error) = unsafe {
            take_status(self.table().cancel_snapshot.expect("validated")(
                self.raw.state,
                generation,
            ))
        } {
            log::error!("bootstrap cancellation request failed; cleanup remains required: {error}");
        }
    }
    fn guard(self: &Arc<Self>) -> anyhow::Result<CallGuard> {
        self.lifecycle
            .compare_exchange(IDLE, CALLING, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|state| {
                if state == RETIRED {
                    drasi_plugin_sdk::__host::transport::Failure::closed()
                } else {
                    drasi_plugin_sdk::__host::transport::Failure::new(
                        abi::status::BUSY,
                        "bootstrap host operation already active",
                    )
                }
            })?;
        Ok(CallGuard {
            remote: self.clone(),
            completed: false,
        })
    }
    // INVARIANT: scoped request service does not complete successfully
    #[allow(clippy::unreachable)]
    async fn call<T: DeserializeOwned>(
        self: &Arc<Self>,
        code: u32,
        state: Option<&dyn BootstrapState>,
    ) -> anyhow::Result<(T, CallGuard)> {
        let guard = self.guard()?;
        if code == STOP {
            self.current_snapshot.store(0, Ordering::Release);
        }
        let bytes = if let Some(state) = state {
            let mut requests = RequestScope::new(READ_STATE..=WRITE_STATE, MAX_CONTROL_BYTES);
            let operation = {
                let durability = wire::encode(&state.durability())?;
                let table = abi::bootstrap::BootstrapState {
                    header: abi::Header::new::<abi::bootstrap::BootstrapState>(),
                    durability: abi::BorrowedBytes::new(&durability),
                    requests: requests.table(),
                };
                self.begin(code, 0, Some(&table))?
            };
            let handler = StateRequests(state);
            tokio::pin!(operation);
            let result = tokio::select! {
                biased;
                result = &mut operation => result.map_err(super::proxy::plugin_operation_cause),
                result = requests.serve(&handler) => {
                    result?;
                    unreachable!("scoped request service does not complete successfully")
                }
            };
            requests.revoke();
            let bytes = result?;
            requests.finish()?;
            bytes
        } else {
            self.begin(code, 0, None)?
                .await
                .map_err(super::proxy::plugin_operation_cause)?
        };
        let decoded = wire::decode(&bytes)?;
        Ok((decoded, guard))
    }
}
impl Drop for Remote {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { self.table().release.expect("validated")(self.raw.state) };
    }
}
struct CallGuard {
    remote: Arc<Remote>,
    completed: bool,
}
impl Drop for CallGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.remote.cancel();
        }
        let _ = self.remote.lifecycle.compare_exchange(
            CALLING,
            IDLE,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

struct Retirement {
    remote: Arc<Remote>,
    resumed: bool,
}
impl BootstrapRetirement for Retirement {
    fn resume(mut self: Box<Self>) {
        self.resumed = true;
    }
    fn retire(self: Box<Self>) {
        drop(self);
    }
}
impl Drop for Retirement {
    fn drop(&mut self) {
        let _ = self.remote.lifecycle.compare_exchange(
            HELD,
            if self.resumed { IDLE } else { RETIRED },
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        if self.remote.lifecycle.load(Ordering::Acquire) == RETIRED {
            self.remote.revoke_bindings();
        }
    }
}
struct StateRequests<'a>(&'a dyn BootstrapState);
#[async_trait]
impl RequestHandler for StateRequests<'_> {
    async fn apply(&self, code: u32, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        match code {
            READ_STATE => {
                wire::decode::<()>(input)?;
                let value = self.0.read().await?;
                if let Some(value) = &value {
                    drasi_contracts::validate_bootstrap_state(value)?;
                }
                wire::encode(&value.map(|bytes| StateBytes::from(bytes.to_vec())))
            }
            WRITE_STATE => {
                let value: StateBytes = wire::decode(input)?;
                drasi_contracts::validate_bootstrap_state(&value)?;
                self.0.write(value.into_vec().into()).await?;
                wire::encode(&())
            }
            _ => anyhow::bail!("unsupported bootstrap state operation"),
        }
    }
}

pub struct PluginBootstrapProxy {
    inner: Arc<Remote>,
    codec: Arc<BinaryEnvelopeCodec>,
    pending: Mutex<Option<bool>>,
    completion: Mutex<Option<Option<Bytes>>>,
    stopping: tokio::sync::Mutex<Option<(OperationFuture, CallGuard)>>,
    subscriber_scope: Option<(Scope, ComponentId)>,
    /// Opened for a catch-up request: its snapshot is the catch-up read.
    catch_up: bool,
}
impl Drop for PluginBootstrapProxy {
    fn drop(&mut self) {
        self.inner.cancel();
        self.inner.revoke_bindings();
    }
}
impl PluginBootstrapProxy {
    pub fn source_progress(&self) -> Option<&Arc<QuerySourceProgress>> {
        self.inner.progress.as_ref()
    }
    async fn stop_inner(&self, retire: bool) -> anyhow::Result<()> {
        let mut stopping = self.stopping.lock().await;
        if stopping.is_none() {
            let guard = self.inner.guard()?;
            self.inner.current_snapshot.store(0, Ordering::Release);
            let operation = self.inner.begin(STOP, 0, None)?;
            *stopping = Some((operation, guard));
        }
        // A cancelled caller must not cancel the accepted provider cleanup.
        // Keep both its operation and acquisition fence until a later waiter joins it.
        let result = (&mut stopping.as_mut().context("accepted stop")?.0).await;
        let (_, mut guard) = stopping.take().context("accepted stop")?;
        let bytes = result.map_err(super::proxy::plugin_operation_cause)?;
        wire::decode::<()>(&bytes)?;
        *self.pending.lock_checked("bootstrap preparation")? = None;
        *self.completion.lock_checked("bootstrap completion")? = None;
        self.inner.cleanup_required.store(false, Ordering::Release);
        self.inner.stopped.store(true, Ordering::Release);
        if retire {
            self.inner.lifecycle.store(RETIRED, Ordering::Release);
            self.inner.revoke_bindings();
        }
        guard.completed = true;
        Ok(())
    }
    async fn prepare_inner(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapPreparation> {
        let (prepared, mut guard) = self.inner.call::<wire::Prepared>(PREPARE, state).await?;
        *self.pending.lock_checked("bootstrap preparation")? = Some(prepared.pending);
        *self.completion.lock_checked("bootstrap completion")? = None;
        guard.completed = true;
        Ok(prepared.preparation.into())
    }
    async fn snapshot_inner(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapSnapshot> {
        let (started, mut guard) = self
            .inner
            .call::<wire::SnapshotStarted>(SNAPSHOT, state)
            .await?;
        if started.generation == 0 {
            self.inner.cancel();
            anyhow::bail!("bootstrap returned an invalid stream generation");
        }
        self.inner
            .current_snapshot
            .store(started.generation, Ordering::Release);
        let stream = SnapshotStream {
            remote: self.inner.clone(),
            codec: self.codec.clone(),
            operation: None,
            ended: false,
            generation: started.generation,
            guard: None,
        };
        wire::validate_watermarks(&started.watermarks)?;
        guard.completed = true;
        Ok(BootstrapSnapshot {
            changes: Box::pin(stream),
            watermarks: started.watermarks.into_iter().map(Into::into).collect(),
        })
    }
}
#[async_trait]
impl SubscriberBootstrapProvider for PluginBootstrapProxy {
    fn freeze_for_retirement(&self) -> anyhow::Result<Box<dyn BootstrapRetirement>> {
        let mut guard = self.inner.guard()?;
        guard.completed = true;
        anyhow::ensure!(
            self.inner.stopped.load(Ordering::Acquire)
                && !self.inner.cleanup_required.load(Ordering::Acquire)
                && self.inner.current_snapshot.load(Ordering::Acquire) == 0,
            "bootstrap must complete stop before retirement"
        );
        self.inner.lifecycle.store(HELD, Ordering::Release);
        Ok(Box::new(Retirement {
            remote: self.inner.clone(),
            resumed: false,
        }))
    }
    fn validate_subscriber_scope(
        &self,
        instance: &str,
        graph: &str,
        component: &ComponentId,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.inner.lifecycle.load(Ordering::Acquire) != RETIRED,
            "bootstrap resource is retired"
        );
        if let Some((scope, owner)) = &self.subscriber_scope {
            anyhow::ensure!(
                scope.instance_id == instance && scope.graph_id == graph && owner == component,
                "bootstrap belongs to another instance/graph/query"
            );
        }
        Ok(())
    }
    fn recovery_reader(&self) -> Option<drasi_lib::graph::SourceProgressReader> {
        self.inner
            .progress
            .clone()
            .map(drasi_lib::graph::SourceProgressReader::Local)
    }

    async fn stop(&self) -> anyhow::Result<()> {
        match self.inner.lifecycle.load(Ordering::Acquire) {
            HELD | RETIRED => Ok(()),
            _ => self.stop_inner(false).await,
        }
    }
    async fn prepare(&self) -> anyhow::Result<BootstrapPreparation> {
        self.prepare_inner(None).await
    }
    async fn prepare_with_state(
        &self,
        state: &dyn BootstrapState,
    ) -> anyhow::Result<BootstrapPreparation> {
        self.prepare_inner(Some(state)).await
    }
    fn has_pending_snapshot(&self) -> anyhow::Result<bool> {
        self.pending
            .lock_checked("bootstrap preparation")?
            .ok_or_else(|| anyhow::anyhow!("bootstrap has not been prepared"))
    }
    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        self.snapshot_inner(None).await
    }
    fn catches_up(&self) -> bool {
        self.catch_up
    }
    async fn open_catch_up(
        &self,
        _after: &drasi_contracts::SourceCatchUp,
        state: Arc<dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapSnapshot> {
        anyhow::ensure!(self.catch_up, drasi_contracts::CatchUpFailure::Unsupported);
        self.snapshot_inner(Some(state.as_ref())).await
    }
    async fn snapshot_with_state(
        &self,
        state: &dyn BootstrapState,
    ) -> anyhow::Result<BootstrapSnapshot> {
        self.snapshot_inner(Some(state)).await
    }
    async fn complete_snapshot(&self) -> anyhow::Result<Vec<BootstrapWatermark>> {
        let (completed, mut guard) = self.inner.call::<wire::Completed>(COMPLETE, None).await?;
        if let Err(error) = wire::validate_watermarks(&completed.watermarks).and_then(|_| {
            completed
                .state
                .as_ref()
                .map_or(Ok(()), |state| drasi_contracts::validate_bootstrap_state(state))
        }) {
            self.inner.cancel();
            return Err(error);
        }
        *self.completion.lock_checked("bootstrap completion")? =
            Some(completed.state.map(|bytes| bytes.into_vec().into()));
        guard.completed = true;
        Ok(completed.watermarks.into_iter().map(Into::into).collect())
    }
    fn completion_state(&self) -> anyhow::Result<Option<Bytes>> {
        self.completion
            .lock_checked("bootstrap completion")?
            .clone()
            .ok_or_else(|| anyhow::anyhow!("bootstrap completion has not finished"))
    }
}

#[async_trait]
impl drasi_lib::graph::ResourceCleanup for PluginBootstrapProxy {
    async fn shutdown(&self) -> anyhow::Result<()> {
        // A held provider already completed stop. Atomically revoke that lease
        // so terminal cleanup cannot be blocked by unknown commit confirmation.
        match self.inner.lifecycle.compare_exchange(
            HELD,
            RETIRED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) | Err(RETIRED) => {
                self.inner.revoke_bindings();
                Ok(())
            }
            Err(_) => self.stop_inner(true).await,
        }
    }
}

struct SnapshotStream {
    remote: Arc<Remote>,
    codec: Arc<BinaryEnvelopeCodec>,
    operation: Option<OperationFuture>,
    ended: bool,
    generation: u64,
    guard: Option<CallGuard>,
}
impl SnapshotStream {
    fn decode(&self, bytes: ReceivedBytes) -> anyhow::Result<Option<ChangeEnvelope>> {
        let bytes: Option<StateBytes> = drasi_plugin_sdk::wire::decode(&bytes)?;
        bytes
            .map(|bytes| self.codec.decode(&bytes).map_err(anyhow::Error::from))
            .transpose()
    }
}
impl Stream for SnapshotStream {
    type Item = anyhow::Result<ChangeEnvelope>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.ended {
            return Poll::Ready(None);
        }
        if self.generation != self.remote.current_snapshot.load(Ordering::Acquire) {
            self.ended = true;
            return Poll::Ready(Some(Err(
                drasi_plugin_sdk::__host::transport::Failure::closed().into(),
            )));
        }
        if self.operation.is_none() {
            let guard = match self.remote.guard() {
                Ok(guard) => guard,
                Err(error) => {
                    self.ended = true;
                    return Poll::Ready(Some(Err(error)));
                }
            };
            self.guard = Some(guard);
            match self.remote.begin(NEXT, self.generation, None) {
                Ok(operation) => self.operation = Some(operation),
                Err(error) => {
                    self.guard.take();
                    self.ended = true;
                    return Poll::Ready(Some(Err(error)));
                }
            }
        }
        let result = match Pin::new(self.operation.as_mut().context("initialized")?).poll(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(result) => result,
        };
        self.operation = None;
        let result = result
            .map_err(super::proxy::plugin_operation_cause)
            .and_then(|bytes| self.decode(bytes));
        if let Some(mut guard) = self.guard.take() {
            guard.completed = result.is_ok();
        }
        match result {
            Ok(Some(envelope)) => Poll::Ready(Some(Ok(envelope))),
            Ok(None) => {
                self.ended = true;
                Poll::Ready(None)
            }
            Err(error) => {
                self.ended = true;
                Poll::Ready(Some(Err(error)))
            }
        }
    }
}
impl Drop for SnapshotStream {
    fn drop(&mut self) {
        self.operation.take();
        self.guard.take();
        if !self.ended {
            self.remote.cancel_snapshot(self.generation);
        }
    }
}
