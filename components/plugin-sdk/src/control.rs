// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::{
    abi,
    transport::{checked_table, take_status, Failure},
    wire,
};
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_contracts::ComponentId;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlDirection {
    Upstream,
    Downstream,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlTarget {
    Upstream,
    Downstream,
    Neighbor(ComponentId),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlNotification {
    Ready,
    NotReady,
    Available,
    Unavailable {
        reason: String,
    },
    /// A typed graph bootstrap session request, relayed upstream through
    /// bootstrap ports (see `drasi_contracts::BootstrapRequest`).
    BootstrapRequest(drasi_contracts::BootstrapRequest),
    Custom {
        kind: String,
        payload: serde_json::Value,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlMessage {
    pub from: ComponentId,
    pub generation: u64,
    pub direction: ControlDirection,
    pub notification: ControlNotification,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendControl {
    pub target: ControlTarget,
    pub notification: ControlNotification,
}

/// Shared handler polled independently of the component's mutable data call.
/// Generation/neighbor validation remains exclusively host-owned.
#[async_trait]
pub trait PluginControlHandler: Send + Sync {
    async fn on_message(
        &self,
        message: ControlMessage,
        control: ControlSender,
    ) -> anyhow::Result<()>;
}

checked_table! {
    struct CheckedControl(abi::Control) {
        retain: unsafe extern "C" fn(*mut std::ffi::c_void),
        release: unsafe extern "C" fn(*mut std::ffi::c_void),
        send: unsafe extern "C" fn(*mut std::ffi::c_void, abi::BorrowedBytes) -> abi::Status,
    }
}

struct RetainedControl(CheckedControl);
// SAFETY: the pointers in this type are only passed back to the producer's callbacks, which the
// ABI requires to be callable from any thread.
unsafe impl Send for RetainedControl {}
// SAFETY: as for `Send` above.
unsafe impl Sync for RetainedControl {}
impl Drop for RetainedControl {
    fn drop(&mut self) {
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (self.0.release)(self.0.context) };
    }
}

/// Constructed before activation and bound by the host. Clones do not keep a graph
/// alive. Queue-full/stale/closed failures are explicit and never wait for data.
#[derive(Clone, Default)]
pub struct ControlSender(Arc<Mutex<Option<Arc<RetainedControl>>>>);
impl ControlSender {
    /// # Safety
    /// `control` is a valid borrowed callback table. Its retain/release functions
    /// keep the producing-side context callable even after component cancellation.
    pub(crate) unsafe fn bind(&self, control: *const abi::Control) -> Result<(), Failure> {
        // SAFETY: the table pointer was passed for this call; `checked_table` refuses null or
        // unaligned pointers and reads only the header until it matches.
        let table = CheckedControl::check(*unsafe { checked_table(control)? })
            .filter(|table| !table.context.is_null())
            .ok_or_else(|| Failure::protocol("incomplete control callback table"))?;
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe { (table.retain)(table.context) };
        let next = Arc::new(RetainedControl(table));
        let old = self
            .0
            .lock_checked("control binding")
            .map_err(|poisoned| Failure::failed(poisoned.to_string()))?
            .replace(next);
        drop(old);
        Ok(())
    }
    pub fn send(
        &self,
        target: ControlTarget,
        notification: ControlNotification,
    ) -> anyhow::Result<()> {
        let binding = self
            .0
            .lock_checked("control binding")
            .map_err(|poisoned| Failure::failed(poisoned.to_string()))?
            .clone()
            .ok_or_else(Failure::closed)?;
        let bytes = wire::encode(&SendControl {
            target,
            notification,
        })?;
        anyhow::ensure!(
            bytes.len() <= abi::MAX_METADATA_BYTES,
            "control message too large"
        );
        // SAFETY: the callback table was validated when it was bound and its context stays
        // retained until release; the call follows the callback's ABI contract.
        unsafe {
            take_status((binding.0.send)(
                binding.0.context,
                abi::BorrowedBytes::new(&bytes),
            ))?
        };
        Ok(())
    }
    pub fn ready(&self) -> anyhow::Result<()> {
        self.send(ControlTarget::Upstream, ControlNotification::Ready)
    }
    pub fn not_ready(&self) -> anyhow::Result<()> {
        self.send(ControlTarget::Upstream, ControlNotification::NotReady)
    }
}
