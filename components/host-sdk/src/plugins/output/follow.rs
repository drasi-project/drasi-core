// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host subscriber of the snapshot-follow extension. A lease is a producer-owned
//! handle, released exactly once when its follow is dropped. Each `next` is one
//! independent cancellable operation carrying the last item this follow actually
//! returned, so the producer resends anything a cancelled or rejected reply
//! could have lost. Leases never outlive the proxy's stop, restart or release.

use super::reads::{failure_error, invalid, Context};
use crate::plugins::proxy::{plugin_operation_cause, RemoteComponent};
use anyhow::Context as _;
use async_trait::async_trait;
use drasi_lib::graph::*;
use drasi_plugin_abi::{self as abi, output_follow as ext};
use drasi_plugin_sdk::{
    __host::transport::{checked_table, take_status, Failure, OperationFuture},
    output_reads::{WireFollowItem, WireFollowLimits, WireNext},
};
use std::{result::Result, sync::Arc};

struct ProviderHandle(ext::OutputFollowProviderHandle);
// SAFETY: The ABI permits concurrent `begin` calls and release on any thread.
unsafe impl Send for ProviderHandle {}
// SAFETY: as for `Send` above.
unsafe impl Sync for ProviderHandle {}

impl ProviderHandle {
    unsafe fn new(raw: ext::OutputFollowProviderHandle) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(raw.vtable)? };
        if raw.state.is_null() || table.release.is_none() {
            return Err(Failure::protocol("incomplete output follow handle"));
        }
        // Dropping an incomplete handle releases it.
        let handle = Self(raw);
        if table.begin.is_none() {
            return Err(Failure::protocol("incomplete output follow handle"));
        }
        Ok(handle)
    }

    /// The lease exists as soon as this returns; the operation opens it.
    fn begin(&self, limits: &[u8]) -> Result<(LeaseHandle, OperationFuture), Failure> {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let table = unsafe { &*self.0.vtable };
        let mut lease = ext::OutputFollowLeaseHandle::null();
        let mut operation = abi::OperationHandle::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status(table.begin.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(
                self.0.state,
                abi::BorrowedBytes::new(limits),
                &mut lease,
                &mut operation,
            ))?;
        }
        // SAFETY: Wrap both before failing so a malformed half is released exactly once.
        let lease = unsafe { LeaseHandle::new(lease) };
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        let operation = unsafe { OperationFuture::new(operation) };
        Ok((lease?, operation?))
    }
}

impl Drop for ProviderHandle {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let table = unsafe { &*self.0.vtable };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { table.release.expect("validated")(self.0.state) };
    }
}

struct LeaseHandle(ext::OutputFollowLeaseHandle);
// SAFETY: Operations on one lease are serialized by its single owner (`&mut` next).
unsafe impl Send for LeaseHandle {}
// SAFETY: as for `Send` above.
unsafe impl Sync for LeaseHandle {}

impl LeaseHandle {
    unsafe fn new(raw: ext::OutputFollowLeaseHandle) -> Result<Self, Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = unsafe { checked_table(raw.vtable)? };
        if raw.state.is_null() || table.release.is_none() {
            return Err(Failure::protocol("incomplete output follow lease"));
        }
        let handle = Self(raw);
        if table.next.is_none() {
            return Err(Failure::protocol("incomplete output follow lease"));
        }
        Ok(handle)
    }

    fn next(&self, request: &[u8]) -> Result<OperationFuture, Failure> {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let table = unsafe { &*self.0.vtable };
        let mut operation = abi::OperationHandle::null();
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe {
            take_status(table.next.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(
                self.0.state,
                abi::BorrowedBytes::new(request),
                &mut operation,
            ))?;
            OperationFuture::new(operation)
        }
    }

    fn snapshot_page(&self) -> Result<OperationFuture, Failure> {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let table = unsafe { &*self.0.vtable };
        let next = table
            .snapshot_page
            .ok_or_else(|| Failure::protocol("follow lease omitted snapshot pages"))?;
        let mut operation = abi::OperationHandle::null();
        // SAFETY: a successful request returned this operation handle, and this side owns it.
        unsafe {
            take_status(next(self.0.state, &mut operation))?;
            OperationFuture::new(operation)
        }
    }
}

impl Drop for LeaseHandle {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        let table = unsafe { &*self.0.vtable };
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { table.release.expect("validated")(self.0.state) };
    }
}

pub(crate) struct PluginFollowProvider {
    handle: ProviderHandle,
    context: Arc<Context>,
}

impl PluginFollowProvider {
    pub(crate) fn open(
        extension: ext::PluginOutputFollow,
        component: &Arc<RemoteComponent>,
        port: &PortId,
        context: Context,
    ) -> anyhow::Result<Self> {
        let mut raw = ext::OutputFollowProviderHandle::null();
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status(extension.open.context(
                "plugin callback table lacks an entry it was validated to have",
            )?(
                component.state(),
                abi::BorrowedBytes::new(port.as_str().as_bytes()),
                &mut raw,
            ))
            .map_err(plugin_operation_cause)?;
        }
        // SAFETY: the other side supplied this pointer for the binding, and the ABI requires it
        // to obey that table's contract (the callee's `# Safety`).
        let handle = unsafe { ProviderHandle::new(raw) }
            .map_err(plugin_operation_cause)
            .with_context(|| format!("output {port} follow handle"))?;
        Ok(Self {
            handle,
            context: Arc::new(context),
        })
    }
}

#[async_trait]
impl SnapshotFollowProvider for PluginFollowProvider {
    async fn snapshot_and_follow(
        &self,
        limits: OutputFollowLimits,
    ) -> Result<OutputSnapshotFollow, OutputReadError> {
        limits.validate()?;
        let request =
            encode_bounded_messagepack(&WireFollowLimits::new(&limits)?, ext::MAX_REQUEST_BYTES)
                .map_err(invalid)?;
        let context = &self.context;
        let (generation, mut changed) = context.fence.enter()?;
        // The lease handle is owned from here: every early return releases it.
        let (lease, operation) = self.handle.begin(&request).map_err(failure_error)?;
        let snapshot = context
            .snapshot_transfer(operation, generation, &mut changed, || {
                lease.snapshot_page()
            })
            .await?;
        let follow = PluginFollow {
            lease,
            context: context.clone(),
            generation,
            cursor: snapshot.cursor().clone(),
            observed: 0,
        };
        Ok(OutputSnapshotFollow::new(snapshot, Box::new(follow)))
    }
}

struct PluginFollow {
    lease: LeaseHandle,
    context: Arc<Context>,
    /// The activation this lease belongs to.
    generation: u64,
    /// The last position this follow returned (initially the snapshot's).
    cursor: OutputCursor,
    /// The last item index this follow returned; sent as the acknowledgement.
    observed: u64,
}

#[async_trait]
impl OutputFollow for PluginFollow {
    async fn next(&mut self) -> Result<ChangeEnvelope, OutputReadError> {
        let context = self.context.clone();
        let (_, mut changed) = context.fence.enter()?;
        if !context.fence.is_current(self.generation) {
            return Err(OutputReadError::Retired);
        }
        let request = encode_bounded_messagepack(
            &WireNext {
                acknowledged: self.observed,
            },
            ext::MAX_REQUEST_BYTES,
        )
        .map_err(invalid)?;
        let operation = self.lease.next(&request).map_err(failure_error)?;
        context.fence.track(&operation);
        let bytes = tokio::select! {
            biased;
            _ = changed.changed() => return Err(OutputReadError::Retired),
            result = operation => result.map_err(failure_error)?,
        };
        if !context.fence.is_current(self.generation) {
            return Err(OutputReadError::Retired);
        }
        if bytes.len() > abi::output_reads::MAX_READ_BYTES {
            return Err(invalid("output follow item exceeds its bound"));
        }
        let item: WireFollowItem<'_> = context.outcome(&bytes)?;
        let expected = self
            .observed
            .checked_add(1)
            .ok_or_else(|| invalid("output follow item index is exhausted"))?;
        if item.index != expected {
            return Err(invalid("output follow skipped or repeated an item"));
        }
        let envelope = context.codec.decode(&item.envelope).map_err(invalid)?;
        if envelope.changes().schema() != context.schema.descriptor() {
            return Err(invalid(
                "followed envelope has another schema than the output",
            ));
        }
        if envelope.system().stream() != self.cursor.producer().stream() {
            return Err(invalid(
                "followed envelope belongs to another stream than its producer's",
            ));
        }
        let progress = GraphProducerProgress::from_envelope(&envelope)
            .map_err(invalid)?
            .ok_or_else(|| invalid("followed envelope lacks its producer's progress"))?;
        if progress.identity() != self.cursor.producer() {
            return Err(OutputReadError::EpochChanged {
                requested: Box::new(self.cursor.producer().clone()),
                current: Box::new(progress.identity().clone()),
            });
        }
        if progress.sequence() <= self.cursor.sequence() {
            return Err(invalid("followed output is out of logical order"));
        }
        // Acknowledge only what is being returned to the caller.
        self.cursor = self.cursor.at_sequence(progress.sequence());
        self.observed = item.index;
        Ok(envelope)
    }
}

#[cfg(test)]
mod tests;
