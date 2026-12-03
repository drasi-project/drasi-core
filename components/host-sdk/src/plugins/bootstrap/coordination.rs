// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::plugins::{library::PluginOwner, services::progress::ProgressBinding};
use anyhow::Context as _;
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_lib::graph::{ComponentId, OutputCatalogue, QuerySourceProgress, ResourceCleanup};
use drasi_plugin_abi::{self as abi, bootstrap_coordination::*};
use drasi_plugin_sdk::{
    __host::bootstrap,
    __host::transport::{self, checked_table, take_reply, take_status, Failure, OperationFuture},
    wire::CreateRequest,
    wire::Scope,
    BootstrapLabels, BootstrapProtocol, CoordinatorDescription, SourceBootstrapMetadata,
    SourceBootstrapOpen,
};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock, Weak,
    },
};

const LIFECYCLE: &str = "bootstrap coordinator lifecycle";

#[cfg(test)]
mod tests;

/// The progress a source coordinator is created with. In a graph this is the
/// source's own port view ([`QuerySourceProgress::port_view`]): the source
/// reads it, and the coordinator serves any subscriber the graph found on the
/// source's edges with that subscriber's actual progress owner. Outside a
/// graph it may be one subscriber's own progress, and the coordinator serves
/// only that subscriber.
pub enum PluginSourceBootstrapProgress {
    Single(Arc<QuerySourceProgress>),
}

impl PluginSourceBootstrapProgress {
    fn validate(&self, request: &CreateRequest) -> anyhow::Result<()> {
        let scope = request
            .scope
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("source bootstrap requires graph scope"))?;
        drasi_contracts::validate_identifier("instance", &scope.instance_id)?;
        drasi_contracts::validate_identifier("graph", &scope.graph_id)?;
        let Self::Single(owner) = self;
        anyhow::ensure!(
            owner.graph_id() == scope.graph_id
                && (owner.component_id() == &request.id) == owner.is_port_view(),
            "source bootstrap progress must be the source's own port view or another \
             component's progress in the same graph"
        );
        Ok(())
    }

    /// The actual progress owner of `consumer`.
    fn owner_for(&self, consumer: &ComponentId) -> Option<Arc<QuerySourceProgress>> {
        let Self::Single(owner) = self;
        if owner.is_port_view() {
            owner.subscriber_progress(consumer)
        } else {
            (owner.component_id() == consumer).then(|| owner.clone())
        }
    }

    fn owns(&self, owner: &Arc<QuerySourceProgress>) -> bool {
        self.owner_for(owner.component_id())
            .is_some_and(|actual| Arc::ptr_eq(&actual, owner))
    }

    /// Whether a query may use `owner` with this coordinator. A port view
    /// learns its subscribers when the graph wires the source's edges, which
    /// may come after the query's provider is created. A subscriber the view
    /// knows must use its actual progress; checked again when the binding
    /// opens a session, so a substitute bound before wiring is refused then.
    /// A query the graph has not wired as a subscriber (a directly driven
    /// provider) uses its own same-graph progress.
    fn may_bind(&self, owner: &Arc<QuerySourceProgress>) -> bool {
        let Self::Single(view) = self;
        if view.is_port_view() && view.subscriber_progress(owner.component_id()).is_none() {
            return owner.graph_id() == view.graph_id() && !owner.is_port_view();
        }
        self.owns(owner)
    }
}

struct Bindings(ProgressBinding);

impl Bindings {
    fn new(owners: &PluginSourceBootstrapProgress) -> anyhow::Result<Self> {
        let PluginSourceBootstrapProgress::Single(owner) = owners;
        Ok(Self(ProgressBinding::new(owner)))
    }

    fn with_table<T>(&self, call: impl FnOnce(&BootstrapProgress) -> T) -> T {
        let single = self.0.table();
        call(&BootstrapProgress {
            header: abi::Header::new::<BootstrapProgress>(),
            single: &single,
        })
    }
}

struct Lifecycle {
    retiring: bool,
    stopped: bool,
    bindings: Option<Bindings>,
}

/// The host handle of a source library's bootstrap coordinator.
///
/// A coordination-capable source creates it from its own progress owners
/// and keeps it for its lifetime: the source coordinates every bootstrap its
/// consumers request through its bootstrap ports. Only the source library owns
/// the engine. The host retains real progress owners and fences construction and
/// open against final retirement. A paired bootstrap provider node, connected to
/// the source's bootstrap input, binds the coordinator of the source that relays
/// its session; see [`Self::registered`].
pub struct PluginSourceBootstrapResource {
    request: CreateRequest,
    protocol: BootstrapProtocol,
    catch_up: bool,
    raw: BootstrapCoordinatorHandle,
    _plugin: Arc<PluginOwner>,
    factory_state: usize,
    owners: PluginSourceBootstrapProgress,
    identity: Option<Arc<crate::plugins::IdentityResource>>,
    lifecycle: Mutex<Lifecycle>,
    stop: tokio::sync::Mutex<Option<OperationFuture>>,
    _telemetry: Option<crate::plugins::telemetry::PluginTelemetryBinding>,
}

// SAFETY: `raw` is the plugin's coordinator handle, whose callbacks the ABI requires to be
// thread-safe, and `_plugin` keeps the library loaded; the other fields are thread-safe.
unsafe impl Send for PluginSourceBootstrapResource {}
// SAFETY: as for `Send` above.
unsafe impl Sync for PluginSourceBootstrapResource {}

struct CoordinatorReleaseGuard {
    raw: Option<BootstrapCoordinatorHandle>,
    release: unsafe extern "C" fn(*mut c_void),
}

impl CoordinatorReleaseGuard {
    unsafe fn new(raw: BootstrapCoordinatorHandle) -> anyhow::Result<Self> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(raw.vtable)? };
        anyhow::ensure!(!raw.state.is_null(), "null bootstrap coordinator state");
        let release = table
            .release
            .ok_or_else(|| anyhow::anyhow!("bootstrap coordinator has no release callback"))?;
        Ok(Self {
            raw: Some(raw),
            release,
        })
    }

    // INVARIANT: owned coordinator
    #[allow(clippy::expect_used)]
    fn into_raw(mut self) -> BootstrapCoordinatorHandle {
        self.raw.take().expect("owned coordinator")
    }
}

impl Drop for CoordinatorReleaseGuard {
    fn drop(&mut self) {
        if let Some(raw) = self.raw.take() {
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            unsafe { (self.release)(raw.state) };
        }
    }
}

unsafe fn coordinator_table(
    raw: BootstrapCoordinatorHandle,
) -> anyhow::Result<BootstrapCoordinatorVtable> {
    // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
    // unaligned pointers and reads only the header until it matches.
    let table = *unsafe { checked_table(raw.vtable)? };
    anyhow::ensure!(
        !raw.state.is_null()
            && table.retain.is_some()
            && table.release.is_some()
            && table.describe.is_some()
            && table.open.is_some()
            && table.stop.is_some(),
        "incomplete bootstrap coordinator table"
    );
    Ok(table)
}

impl PluginSourceBootstrapResource {
    pub(in crate::plugins) fn create(
        request: CreateRequest,
        owners: PluginSourceBootstrapProgress,
        extension: PluginBootstrapCoordination,
        factory_state: *mut c_void,
        plugin: Arc<PluginOwner>,
        identity: Option<Arc<crate::plugins::IdentityResource>>,
        telemetry: Option<crate::plugins::telemetry::PluginTelemetryBinding>,
    ) -> anyhow::Result<Arc<Self>> {
        owners.validate(&request)?;
        let bindings = Bindings::new(&owners)?;
        anyhow::ensure!(
            request.activation_credentials_bound == identity.is_some(),
            "source bootstrap identity binding does not match its creation request"
        );
        let bytes = if identity.is_some() {
            drasi_plugin_sdk::__host::activation_credentials::encode_bound_create_request(&request)?
        } else {
            bootstrap::encode(&request)?
        };
        anyhow::ensure!(
            bytes.len() <= abi::bootstrap::MAX_CONTROL_BYTES,
            "source bootstrap request exceeds supported size"
        );
        let mut raw = BootstrapCoordinatorHandle::null();
        crate::plugins::telemetry::scope(telemetry.as_ref(), || {
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            bindings.with_table(|table| unsafe {
                take_status(extension.create.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(
                    factory_state,
                    abi::BorrowedBytes::new(&bytes),
                    table,
                    &mut raw,
                ))
            })?;
            Ok(())
        })?;
        // SAFETY: A valid release callback owns even an otherwise incomplete handle.
        // Install it before validating the rest of the producer's table.
        let owner = unsafe { CoordinatorReleaseGuard::new(raw)? };
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { coordinator_table(raw)? };
        // SAFETY: An early return drops the guard, which releases the handle.
        let described: CoordinatorDescription = bootstrap::decode(&unsafe {
            take_reply(table.describe.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(raw.state))?
        })?;
        let resource = Arc::new(Self {
            request,
            protocol: described.protocol,
            catch_up: described.catch_up,
            raw: owner.into_raw(),
            _plugin: plugin,
            factory_state: factory_state as usize,
            owners,
            identity,
            lifecycle: Mutex::new(Lifecycle {
                retiring: false,
                stopped: false,
                bindings: Some(bindings),
            }),
            stop: tokio::sync::Mutex::new(None),
            _telemetry: telemetry,
        });
        resource.validate_source_request(&described.source)?;
        Ok(resource)
    }

    fn validate_scope(&self, scope: Option<&Scope>) -> anyhow::Result<()> {
        let expected = self.request.scope.as_ref().context("validated scope")?;
        anyhow::ensure!(
            scope.is_some_and(|scope| scope.instance_id == expected.instance_id
                && scope.graph_id == expected.graph_id),
            "source bootstrap belongs to another instance or graph"
        );
        Ok(())
    }

    fn validate_source_request(&self, request: &CreateRequest) -> anyhow::Result<()> {
        self.validate_scope(request.scope.as_ref())?;
        anyhow::ensure!(
            request.id == self.request.id
                && request.implementation == self.request.implementation
                && request.configuration_version == self.request.configuration_version
                && request.configuration == self.request.configuration,
            "source bootstrap source identity, implementation or configuration mismatch"
        );
        // Resource generation is not a component generation. Actual owner identity
        // and the retired engine's leases fence reconstructed source instances.
        Ok(())
    }

    pub(in crate::plugins) fn validate_factory(
        &self,
        state: *mut c_void,
        plugin: &Arc<PluginOwner>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            Arc::ptr_eq(&self._plugin, plugin) && self.factory_state == state as usize,
            "source bootstrap belongs to another actual factory"
        );
        Ok(())
    }

    pub(crate) fn validate_identity(
        &self,
        identity: Option<&Arc<crate::plugins::IdentityResource>>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            match (&self.identity, identity) {
                (Some(expected), Some(actual)) => Arc::ptr_eq(expected, actual),
                (None, None) => true,
                _ => false,
            },
            "source bootstrap requires the exact actual live identity resource"
        );
        Ok(())
    }

    pub(crate) fn with_source<T>(
        &self,
        request: &CreateRequest,
        single: Option<&Arc<QuerySourceProgress>>,
        call: impl FnOnce(&BootstrapCoordinatorHandle) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        self.validate_source_request(request)?;
        let PluginSourceBootstrapProgress::Single(actual) = &self.owners;
        anyhow::ensure!(
            single.is_some_and(|owner| Arc::ptr_eq(actual, owner)),
            "source bootstrap requires the exact actual live progress owner"
        );
        let lifecycle = self.lifecycle.lock_checked(LIFECYCLE)?;
        anyhow::ensure!(!lifecycle.retiring, "source bootstrap resource is retired");
        call(&self.raw)
    }

    #[cfg(test)]
    pub(crate) fn bind_query(
        self: &Arc<Self>,
        query: &ComponentId,
        scope: &Scope,
        owner: &Arc<QuerySourceProgress>,
        labels: Option<BootstrapLabels>,
    ) -> anyhow::Result<SourceBootstrapBinding> {
        self.bind_query_after(query, scope, owner, labels, None)
    }

    /// Bind a query's paired provider; with `catch_up_after`, the provider
    /// answers that catch-up request instead of a snapshot.
    pub(crate) fn bind_query_after(
        self: &Arc<Self>,
        query: &ComponentId,
        scope: &Scope,
        owner: &Arc<QuerySourceProgress>,
        labels: Option<BootstrapLabels>,
        catch_up_after: Option<drasi_contracts::SourceCatchUp>,
    ) -> anyhow::Result<SourceBootstrapBinding> {
        anyhow::ensure!(
            catch_up_after.is_none() || self.catch_up,
            "source '{}' does not answer catch-up requests",
            self.request.id
        );
        self.validate_scope(Some(scope))?;
        anyhow::ensure!(
            owner.component_id() == query && self.owners.may_bind(owner),
            "paired bootstrap requires its captured actual query progress owner"
        );
        let lifecycle = self.lifecycle.lock_checked(LIFECYCLE)?;
        anyhow::ensure!(!lifecycle.retiring, "source bootstrap resource is retired");
        Ok(SourceBootstrapBinding(Arc::new(QueryBinding {
            coordinator: self.clone(),
            owner: owner.clone(),
            progress: ProgressBinding::new(owner),
            open: bootstrap::encode(&SourceBootstrapOpen {
                query: query.clone(),
                labels: labels.clone(),
                catch_up_after: catch_up_after.clone(),
            })?,
            metadata: bootstrap::encode(&SourceBootstrapMetadata {
                source: self.request.id.clone(),
                protocol: self.protocol.clone(),
                query: query.clone(),
                labels,
                catch_up_after,
            })?,
            revoked: AtomicBool::new(false),
        })))
    }

    fn open(
        &self,
        open: &[u8],
        progress: &ProgressBinding,
    ) -> anyhow::Result<abi::bootstrap::BootstrapHandle> {
        let lifecycle = self.lifecycle.lock_checked(LIFECYCLE)?;
        anyhow::ensure!(!lifecycle.retiring, "source bootstrap resource is retired");
        let mut raw = abi::bootstrap::BootstrapHandle::null();
        let progress = progress.table();
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe {
            take_status((*self.raw.vtable).open.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(
                self.raw.state,
                abi::BorrowedBytes::new(open),
                &progress,
                &mut raw,
            ))?;
        }
        Ok(raw)
    }
}

#[async_trait]
impl ResourceCleanup for PluginSourceBootstrapResource {
    async fn shutdown(&self) -> anyhow::Result<()> {
        {
            let mut lifecycle = self.lifecycle.lock_checked(LIFECYCLE)?;
            if lifecycle.stopped {
                return Ok(());
            }
            lifecycle.retiring = true;
        }
        let mut pending = self.stop.lock().await;
        if self.lifecycle.lock_checked(LIFECYCLE)?.stopped {
            return Ok(());
        }
        if pending.is_none() {
            let mut raw = abi::OperationHandle::null();
            crate::plugins::telemetry::scope(self._telemetry.as_ref(), || {
                // SAFETY: the table was checked when the handle was adopted and stays valid
                // while the handle is owned.
                unsafe {
                    take_status((*self.raw.vtable).stop.context(
                        "plugin callback table lacks an entry it was validated to have",
                    )?(self.raw.state, &mut raw))?;
                }
                Ok(())
            })?;
            // SAFETY: a successful request returned this operation handle, and this side owns
            // it.
            unsafe {
                *pending = Some(OperationFuture::new(raw)?);
            }
        }
        // Poll in place: dropping this await leaves the accepted operation and
        // every progress binding in the resource for the next cleanup attempt.
        let result = pending.as_mut().context("accepted stop")?.await;
        *pending = None;
        anyhow::ensure!(
            result?.is_empty(),
            "bootstrap coordinator stop returned an unexpected payload"
        );
        let mut lifecycle = self.lifecycle.lock_checked(LIFECYCLE)?;
        lifecycle.stopped = true;
        lifecycle.bindings = None;
        Ok(())
    }
}

impl Drop for PluginSourceBootstrapResource {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { (*self.raw.vtable).release.expect("validated")(self.raw.state) };
    }
}

struct QueryBinding {
    coordinator: Arc<PluginSourceBootstrapResource>,
    owner: Arc<QuerySourceProgress>,
    /// The query's progress capability, passed to each session the binding
    /// opens; revoked with the binding.
    progress: ProgressBinding,
    open: Vec<u8>,
    metadata: Vec<u8>,
    revoked: AtomicBool,
}

pub(crate) struct SourceBootstrapBinding(Arc<QueryBinding>);

impl SourceBootstrapBinding {
    pub(crate) fn revoke(&self) {
        self.0.revoked.store(true, Ordering::Release);
        self.0.progress.revoke();
    }

    pub(crate) fn table(&self) -> SourceBootstrap {
        SourceBootstrap {
            header: abi::Header::new::<SourceBootstrap>(),
            context: Arc::as_ptr(&self.0) as *mut c_void,
            retain: Some(retain),
            release: Some(release),
            describe: Some(describe),
            open: Some(open),
        }
    }
}

impl Drop for SourceBootstrapBinding {
    fn drop(&mut self) {
        self.revoke();
    }
}

unsafe fn binding<'a>(context: *mut c_void) -> Result<&'a QueryBinding, Failure> {
    if context.is_null() {
        return Err(Failure::protocol("null source bootstrap binding"));
    }
    // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps it
    // alive until the release callback, and null is refused.
    Ok(unsafe { &*context.cast::<QueryBinding>() })
}
unsafe extern "C" fn retain(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe {
        Arc::increment_strong_count(context.cast::<QueryBinding>())
    });
}
unsafe extern "C" fn release(context: *mut c_void) {
    // SAFETY: the context is an `Arc` this side leaked when it handed out the table; the ABI
    // pairs every retain with one release.
    transport::drop_boundary(|| unsafe {
        Arc::decrement_strong_count(context.cast::<QueryBinding>())
    });
}
unsafe extern "C" fn describe(context: *mut c_void) -> abi::Reply {
    transport::reply_boundary(|| {
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let binding = unsafe { binding(context)? };
        if binding.revoked.load(Ordering::Acquire) {
            return Err(Failure::closed());
        }
        let lifecycle = binding
            .coordinator
            .lifecycle
            .lock_checked(LIFECYCLE)
            .map_err(|poisoned| Failure::failed(poisoned.to_string()))?;
        if lifecycle.retiring {
            return Err(Failure::closed());
        }
        Ok(binding.metadata.clone())
    })
}
unsafe extern "C" fn open(
    context: *mut c_void,
    out: *mut abi::bootstrap::BootstrapHandle,
) -> abi::Status {
    transport::status_boundary(|| {
        if out.is_null() {
            return Err(Failure::protocol("null paired bootstrap output"));
        }
        // SAFETY: the pointer is the state this side handed out with its table; the ABI keeps
        // it alive until the release callback, and null is refused.
        let binding = unsafe { binding(context)? };
        if binding.revoked.load(Ordering::Acquire) {
            return Err(Failure::closed());
        }
        if !binding.coordinator.owners.may_bind(&binding.owner) {
            return Err(Failure::from(anyhow::anyhow!(
                "paired bootstrap requires its captured actual query progress owner"
            )));
        }
        let raw = binding
            .coordinator
            .open(&binding.open, &binding.progress)
            .map_err(Failure::from)?;
        // SAFETY: `out` is the output slot passed for this call; the ABI requires it to be
        // writable and unowned, and `write_out` refuses null.
        unsafe { transport::write_out(out, raw) }
    })
}

type DirectoryKey = (String, String, ComponentId);

/// A registered coordinator and the running graph it was constructed in.
/// Graphs in different runtimes of one process may reuse instance, graph and
/// component IDs, so a graph-constructed coordinator is found only from the
/// same graph.
struct DirectoryEntry {
    graph: Option<OutputCatalogue>,
    coordinator: Weak<PluginSourceBootstrapResource>,
}

impl DirectoryEntry {
    fn scoped_to(&self, graph: Option<&OutputCatalogue>) -> bool {
        match (&self.graph, graph) {
            (Some(entry), Some(graph)) => entry.same_graph(graph),
            (None, None) => true,
            _ => false,
        }
    }
}

/// Coordinators of live sources in this process, keyed by instance,
/// graph and source component, and told apart by their running graph. This is
/// the source library's engine handle, not a graph resource: bootstrap
/// requests and replies still travel over the source's bootstrap edges and
/// pipes.
fn directory() -> &'static Mutex<BTreeMap<DirectoryKey, Vec<DirectoryEntry>>> {
    static DIRECTORY: OnceLock<Mutex<BTreeMap<DirectoryKey, Vec<DirectoryEntry>>>> =
        OnceLock::new();
    DIRECTORY.get_or_init(Default::default)
}

/// Removes a source's coordinator from the directory when the source is dropped.
pub(crate) struct SourceCoordinatorRegistration {
    key: DirectoryKey,
    coordinator: Weak<PluginSourceBootstrapResource>,
}

impl Drop for SourceCoordinatorRegistration {
    fn drop(&mut self) {
        {
            let mut directory = directory().lock_recover();
            if let Some(entries) = directory.get_mut(&self.key) {
                entries.retain(|entry| {
                    !Weak::ptr_eq(&entry.coordinator, &self.coordinator)
                        && entry.coordinator.strong_count() > 0
                });
                if entries.is_empty() {
                    directory.remove(&self.key);
                }
            }
        }
    }
}

impl PluginSourceBootstrapResource {
    /// Publishes this coordinator as its source's coordinator in `graph`. A
    /// replacement source instance in the same graph supersedes its
    /// predecessor's entry.
    pub(crate) fn register(
        self: &Arc<Self>,
        graph: Option<OutputCatalogue>,
    ) -> anyhow::Result<SourceCoordinatorRegistration> {
        let scope = self.request.scope.as_ref().context("validated scope")?;
        let key = (
            scope.instance_id.clone(),
            scope.graph_id.clone(),
            self.request.id.clone(),
        );
        let coordinator = Arc::downgrade(self);
        let mut directory = directory().lock_checked("bootstrap coordinator directory")?;
        let entries = directory.entry(key.clone()).or_default();
        entries.retain(|entry| {
            !entry.scoped_to(graph.as_ref()) && entry.coordinator.strong_count() > 0
        });
        entries.push(DirectoryEntry {
            graph,
            coordinator: coordinator.clone(),
        });
        Ok(SourceCoordinatorRegistration { key, coordinator })
    }

    /// The coordinator of the live source `source` in `graph`, the
    /// running graph whose output catalogue a component was constructed with.
    pub fn registered(
        instance: &str,
        graph: &str,
        source: &ComponentId,
        running: Option<&OutputCatalogue>,
    ) -> Option<Arc<Self>> {
        directory()
            .lock_recover()
            .get(&(instance.to_owned(), graph.to_owned(), source.clone()))?
            .iter()
            .rev()
            .filter(|entry| entry.scoped_to(running))
            .find_map(|entry| entry.coordinator.upgrade())
    }

    /// The source component this coordinator belongs to.
    pub fn source(&self) -> &ComponentId {
        &self.request.id
    }

    /// Whether the source library's coordinator answers catch-up requests.
    pub fn catches_up(&self) -> bool {
        self.catch_up
    }

    /// The coordination protocol the source library's coordinator implements.
    pub fn protocol(&self) -> &BootstrapProtocol {
        &self.protocol
    }

    /// The actual progress owner of `consumer`, one of the source's bootstrap
    /// consumers.
    pub fn owner_for(&self, consumer: &ComponentId) -> Option<Arc<QuerySourceProgress>> {
        self.owners.owner_for(consumer)
    }
}
