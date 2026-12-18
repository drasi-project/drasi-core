// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Internal source/bootstrap coordination without application database access.

use crate::{
    abi::{self, bootstrap_coordination::*},
    bootstrap::{self, SubscriberScope},
    transport::{self, Failure},
    wire::CreateRequest,
    ControlSender, CreatedComponent, DurableBootstrapProvider, ServiceBindings,
};
use async_trait::async_trait;
use drasi_contracts::{
    BootstrapLabels, BootstrapProtocol, CatchUpFailure, ComponentId, SourceCatchUp,
    SourceProgressView,
};
use serde::{Deserialize, Serialize};
use std::{ffi::c_void, sync::Arc};

/// The reader kept active by the coordinator resource, including before source start.
#[derive(Clone)]
pub enum SourceBootstrapProgress {
    /// The source's single progress reader.
    Single(SourceProgressView),
}

/// The source's independently negotiated live-reader binding.
pub enum SourceBootstrapLiveProgress {
    /// The source's single progress reader.
    Single(SourceProgressView),
}

/// A source's bootstrap coordinator: constructs the source and opens the
/// bootstrap providers that read the source's own data for its queries.
#[async_trait]
pub trait PluginSourceBootstrapCoordinator: Send + Sync {
    /// Returns the coordination protocol this coordinator implements. It must equal
    /// the protocol the source declares in its description
    /// (`ComponentDescription::coordination`); paired providers require it.
    fn protocol(&self) -> BootstrapProtocol;

    /// Configuration-only source construction using this coordinator's engine.
    /// `services` are the Host services bound for the source, as
    /// `Factory::create` receives them; their source progress is the binding
    /// `live` reads, and their on-demand credentials are present when the
    /// factory declares `HostServices::credentials` and the graph binds an
    /// identity.
    fn create_source(
        &self,
        request: &CreateRequest,
        control: ControlSender,
        live: SourceBootstrapLiveProgress,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent>;

    /// Opens a provider using the port-view reader the SDK captured. The
    /// provider uses the source's own settings and selects only the elements
    /// carrying `labels` (the query's declared labels) within the source's
    /// own selection; `None` selects everything the source captures.
    fn open(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&BootstrapLabels>,
    ) -> anyhow::Result<Arc<dyn DurableBootstrapProvider>>;

    /// Returns whether [`Self::open_catch_up`] answers catch-up requests. It matches
    /// the source's declared offer (`BootstrapCoordination::catch_up`).
    fn catches_up(&self) -> bool {
        false
    }

    /// Opens a provider that answers a returning query's catch-up request:
    /// its snapshot is the source's own changes after `after`, read from the
    /// source's history in the source's order, and its completion watermark
    /// is the position that read reached. Its preparation returns
    /// `ResetRequired` when the source no longer retains those changes; only
    /// that query then resets or fails, as its recovery policy says.
    fn open_catch_up(
        &self,
        _query: &ComponentId,
        _progress: SourceProgressView,
        _labels: Option<&BootstrapLabels>,
        _after: &SourceCatchUp,
    ) -> anyhow::Result<Arc<dyn DurableBootstrapProvider>> {
        Err(CatchUpFailure::Unsupported.into())
    }

    /// Retires the actual workers and leases before the host revokes readers.
    async fn stop(&self) -> anyhow::Result<()>;
}

/// The typed pairing a paired provider receives: the actual source and the
/// coordination protocol it declared, the query, and the query's labels. A
/// provider never reads the source's configuration or implementation.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceBootstrapMetadata {
    /// The source.
    pub source: ComponentId,
    /// The coordination protocol the source declared.
    pub protocol: BootstrapProtocol,
    /// The query being initialized.
    pub query: ComponentId,
    /// The query's declared labels, or `None` for everything the source
    /// captures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<BootstrapLabels>,
    /// The query's catch-up request, when the provider answers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catch_up_after: Option<SourceCatchUp>,
}

/// What a source coordinator's `describe` returns: the source request it
/// was created for and the protocol it implements.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoordinatorDescription {
    /// The creation request of the source.
    pub source: CreateRequest,
    /// The coordination protocol the coordinator implements.
    pub protocol: BootstrapProtocol,
    /// The coordinator answers catch-up requests.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub catch_up: bool,
}

checked_table! {
    struct CheckedPairing(SourceBootstrap) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        describe: unsafe extern "C" fn(*mut std::ffi::c_void) -> abi::Reply,
        open: unsafe extern "C" fn(
            *mut std::ffi::c_void,
            *mut abi::bootstrap::BootstrapHandle,
        ) -> abi::Status,
    }
}

/// A query-scoped pairing supplied only to its independently loaded bootstrap provider.
/// It can acquire a bootstrap provider, but cannot run SQL or mutate progress.
pub struct SourceBootstrapPairing {
    raw: CheckedPairing,
    metadata: SourceBootstrapMetadata,
}

// SAFETY: the pointers in this type are only passed back to the producer's callbacks, which the
// ABI requires to be callable from any thread.
unsafe impl Send for SourceBootstrapPairing {}
// SAFETY: as for `Send` above.
unsafe impl Sync for SourceBootstrapPairing {}

impl SourceBootstrapPairing {
    /// Binds the Host's source/bootstrap pairing table, retaining it.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid or incomplete table.
    ///
    /// # Safety
    ///
    /// The table must obey the versioned producer-owned callback contract.
    pub(crate) unsafe fn from_borrowed(raw: *const SourceBootstrap) -> anyhow::Result<Self> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let raw = CheckedPairing::check(*unsafe { transport::checked_table(raw)? })
            .filter(|raw| !raw.context.is_null())
            .ok_or_else(|| anyhow::anyhow!("incomplete source/bootstrap pairing"))?;
        let bytes =
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            unsafe { transport::take_reply((raw.describe)(raw.context))? };
        let metadata: SourceBootstrapMetadata = bootstrap::decode(&bytes)?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (raw.retain)(raw.context) };
        Ok(Self { raw, metadata })
    }

    /// Returns the pairing the provider received.
    pub fn metadata(&self) -> &SourceBootstrapMetadata {
        &self.metadata
    }

    /// Opens the source-owned bootstrap provider through the bootstrap ABI.
    ///
    /// # Errors
    ///
    /// Returns an error when the Host refuses to open it or returns an
    /// invalid provider.
    pub fn open(&self) -> anyhow::Result<PairedBootstrapProvider> {
        let mut raw = abi::bootstrap::BootstrapHandle::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            transport::take_status((self.raw.open)(self.raw.context, &mut raw))?;
            PairedBootstrapProvider::from_raw(raw)
        }
    }
}

impl Drop for SourceBootstrapPairing {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.raw.release)(self.raw.context) };
    }
}

/// Owns a provider allocated by the source library. Its Rust layout is never
/// transferred: only the original handle and producer callbacks cross the ABI.
pub struct PairedBootstrapProvider {
    raw: abi::bootstrap::BootstrapHandle,
    /// The handle's release callback, checked when the handle was adopted.
    release: unsafe extern "C" fn(*mut std::ffi::c_void),
}

impl PairedBootstrapProvider {
    unsafe fn from_raw(raw: abi::bootstrap::BootstrapHandle) -> anyhow::Result<Self> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { transport::checked_table(raw.vtable)? };
        let release = table
            .release
            .filter(|_| !raw.state.is_null())
            .ok_or_else(|| anyhow::anyhow!("incomplete paired bootstrap provider"))?;
        let provider = Self { raw, release };
        anyhow::ensure!(
            table.begin.is_some() && table.cancel_snapshot.is_some(),
            "incomplete paired bootstrap operations"
        );
        Ok(provider)
    }

    /// Transfers the handle; the receiver releases it.
    pub(crate) fn into_raw(self) -> abi::bootstrap::BootstrapHandle {
        std::mem::ManuallyDrop::new(self).raw
    }
}

impl Drop for PairedBootstrapProvider {
    fn drop(&mut self) {
        // SAFETY: `release` was checked when the handle was adopted, and an owned
        // handle is released exactly once, here.
        unsafe { (self.release)(self.raw.state) };
    }
}

/// Refuses a source create request that is not the one its coordinator was
/// created with: the same component, implementation, configuration version
/// and configuration, activation-credential binding, instance and graph.
/// `source` names the source in the error.
pub fn ensure_coordinated_request(
    coordinator: &CreateRequest,
    request: &CreateRequest,
    source: &str,
) -> anyhow::Result<()> {
    let expected = coordinator
        .scope
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("{source} coordinator scope is missing"))?;
    let actual = request
        .scope
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("{source} source scope is missing"))?;
    anyhow::ensure!(
        request.id == coordinator.id
            && request.implementation == coordinator.implementation
            && request.configuration_version == coordinator.configuration_version
            && request.configuration == coordinator.configuration
            && request.activation_credentials_bound == coordinator.activation_credentials_bound
            && actual.instance_id == expected.instance_id
            && actual.graph_id == expected.graph_id,
        "{source} source does not match its actual coordinator binding"
    );
    Ok(())
}

/// The paired provider a coordinator opens for a new subscriber when its
/// source takes no snapshot: the subscriber starts with the live stream, so
/// its session completes at once with nothing. A returning subscriber catches
/// up through [`PluginSourceBootstrapCoordinator::open_catch_up`] instead.
pub struct LiveStartProvider {
    progress: SourceProgressView,
}

impl LiveStartProvider {
    /// Creates a live start for the subscriber `progress` belongs to, opened by the
    /// coordinator created by `coordinator`.
    ///
    /// # Errors
    ///
    /// Returns an error when the coordinator has no scope.
    pub fn new(coordinator: &CreateRequest, progress: SourceProgressView) -> anyhow::Result<Self> {
        SubscriberScope::of_subscriber(coordinator, &progress)?;
        Ok(Self { progress })
    }
}

#[async_trait]
impl DurableBootstrapProvider for LiveStartProvider {
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }
    async fn prepare(
        &self,
        _state: Option<&dyn drasi_contracts::BootstrapState>,
    ) -> anyhow::Result<drasi_contracts::BootstrapPreparation> {
        Ok(drasi_contracts::BootstrapPreparation::Ready)
    }
    fn has_pending_snapshot(&self) -> anyhow::Result<bool> {
        Ok(false)
    }
    async fn snapshot(
        &self,
        _state: Option<&dyn drasi_contracts::BootstrapState>,
    ) -> anyhow::Result<drasi_contracts::BootstrapSnapshot> {
        Ok(drasi_contracts::BootstrapSnapshot {
            changes: Box::pin(futures::stream::empty()),
            watermarks: Vec::new(),
        })
    }
    async fn complete_snapshot(&self) -> anyhow::Result<Vec<drasi_contracts::BootstrapWatermark>> {
        Ok(Vec::new())
    }
    fn completion_state(&self) -> anyhow::Result<Option<bytes::Bytes>> {
        Ok(None)
    }
    async fn stop(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

pub(crate) unsafe fn decode_open(
    bytes: abi::BorrowedBytes,
) -> Result<super::SourceBootstrapOpen, Failure> {
    // SAFETY: the ABI keeps a borrowed buffer readable for the duration of this call;
    // `borrowed_bytes` enforces the size bound.
    let open: super::SourceBootstrapOpen = bootstrap::decode(unsafe {
        transport::borrowed_bytes(bytes, abi::bootstrap::MAX_CONTROL_BYTES)?
    })
    .map_err(Failure::from)?;
    if let Some(labels) = &open.labels {
        labels.validate().map_err(Failure::from)?;
    }
    Ok(open)
}

pub(crate) fn require_context(context: *mut c_void) -> Result<(), Failure> {
    if context.is_null() {
        Err(Failure::protocol("null bootstrap coordinator"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    unsafe extern "C" fn release_provider(raw: *mut c_void) {
        let count = unsafe { Box::from_raw(raw.cast::<Arc<AtomicUsize>>()) };
        count.fetch_add(1, Ordering::AcqRel);
    }

    #[test]
    fn malformed_linked_provider_releases_transferred_ownership() {
        static INCOMPLETE: abi::bootstrap::BootstrapVtable = abi::bootstrap::BootstrapVtable {
            header: abi::Header::new::<abi::bootstrap::BootstrapVtable>(),
            release: Some(release_provider),
            begin: None,
            cancel_snapshot: None,
        };
        let released = Arc::new(AtomicUsize::new(0));
        let raw = abi::bootstrap::BootstrapHandle {
            state: Box::into_raw(Box::new(released.clone())).cast(),
            vtable: &INCOMPLETE,
        };
        assert!(unsafe { PairedBootstrapProvider::from_raw(raw) }.is_err());
        assert_eq!(released.load(Ordering::Acquire), 1);
        assert_eq!(Arc::strong_count(&released), 1);
    }
}
