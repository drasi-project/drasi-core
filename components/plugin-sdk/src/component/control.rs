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

/// The direction a control message travelled.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlDirection {
    /// From a subscriber towards its producers.
    Upstream,
    /// From a producer towards its subscribers.
    Downstream,
}
/// Where to send a control message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlTarget {
    /// To the component's producers.
    Upstream,
    /// To the component's subscribers.
    Downstream,
    /// To one connected component.
    Neighbor(ComponentId),
}
/// A control notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlNotification {
    /// The sender is ready.
    Ready,
    /// The sender is not ready.
    NotReady,
    /// The sender's resource is available.
    Available,
    /// The sender's resource is unavailable.
    Unavailable {
        /// Why it is unavailable.
        reason: String,
    },
    /// A typed graph bootstrap session request, relayed upstream through
    /// bootstrap ports (see `drasi_contracts::BootstrapRequest`).
    BootstrapRequest(drasi_contracts::BootstrapRequest),
    /// A plugin-defined notification.
    Custom {
        /// The notification's kind.
        kind: String,
        /// Its payload.
        payload: serde_json::Value,
    },
}
/// A control message a component received.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlMessage {
    /// The sending component.
    pub from: ComponentId,
    /// The sender's construction generation.
    pub generation: u64,
    /// The direction the message travelled.
    pub direction: ControlDirection,
    /// The notification.
    pub notification: ControlNotification,
}
/// The payload a component sends through the Host's control table.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendControl {
    /// Where to send it.
    pub target: ControlTarget,
    /// The notification.
    pub notification: ControlNotification,
}

/// Handles the control messages a component receives.
///
/// A shared handler polled independently of the component's mutable data call.
/// Generation/neighbor validation remains exclusively host-owned.
#[async_trait]
pub trait PluginControlHandler: Send + Sync {
    /// Handles one control message; `control` sends replies.
    ///
    /// # Errors
    ///
    /// Returns an error when the message cannot be handled.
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

/// Sends control messages from a component.
///
/// Constructed before activation and bound by the host. Clones do not keep a graph
/// alive. Queue-full/stale/closed failures are explicit and never wait for data.
#[derive(Clone, Default)]
pub struct ControlSender(Arc<Mutex<Option<Arc<RetainedControl>>>>);
impl ControlSender {
    /// Binds the Host's control table, replacing an earlier binding.
    ///
    /// # Safety
    ///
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
    /// Sends a notification without waiting for data capacity.
    ///
    /// # Errors
    ///
    /// Returns an error before the control table is bound, after it is closed, for
    /// an oversized message, or when the Host refuses it (queue full or stale).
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
    /// Tells upstream producers that the component is ready.
    ///
    /// # Errors
    ///
    /// Returns an error as [`ControlSender::send`] does.
    pub fn ready(&self) -> anyhow::Result<()> {
        self.send(ControlTarget::Upstream, ControlNotification::Ready)
    }
    /// Tells upstream producers that the component is not ready.
    ///
    /// # Errors
    ///
    /// Returns an error as [`ControlSender::send`] does.
    pub fn not_ready(&self) -> anyhow::Result<()> {
        self.send(ControlTarget::Upstream, ControlNotification::NotReady)
    }
}
