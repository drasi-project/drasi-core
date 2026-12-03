// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Query-owned bootstrap providers.
//!
//! Every factory has a required pure describer: from one configuration it
//! returns the provider's declared bootstrap output (completion kind, source
//! pairing protocol, element namespace and identity) as MessagePack, and the
//! host forwards it unchanged to the graph, which checks the provider's edge
//! when it binds. `create` receives a `BootstrapCreateRequest`: the creation
//! request plus the session (the served source and stream the graph relation
//! supplies, and the requesting query's declared labels).
//!
//! Factories are configuration-only. Operations are caller-polled and serialized
//! per provider. NEXT transfers one envelope, never an unbounded snapshot.
//! Cancelling/dropping a stream requests cancellation; STOP must finish cleanup
//! before the owner releases storage or constructs a replacement.

use crate::{recovery::SourceProgress, BorrowedBytes, Header, OperationHandle, Reply, Status};
use std::{ffi::c_void, ptr};

/// The largest encoded bootstrap control payload, in bytes.
pub const MAX_CONTROL_BYTES: usize = 1024 * 1024;
/// The largest durable bootstrap state, in bytes.
pub const MAX_STATE_BYTES: usize = 65_536;
/// The most watermarks a snapshot or completion carries.
pub const MAX_WATERMARKS: usize = 4096;
/// Prepares the provider with its durable state and reports whether it is
/// ready or needs a snapshot.
pub const PREPARE: u32 = 1;
/// Starts the snapshot stream and returns its generation and watermarks.
pub const SNAPSHOT: u32 = 2;
/// Returns the next envelope of the snapshot stream, or none at its end.
pub const NEXT: u32 = 3;
/// Completes an ended snapshot and returns its watermarks and completion state.
pub const COMPLETE: u32 = 4;
/// Cancels the stream and stops the provider; required before release.
pub const STOP: u32 = 5;
/// Reads the durable bootstrap state through [`BootstrapState::requests`].
pub const READ_STATE: u32 = 101;
/// Writes the durable bootstrap state through [`BootstrapState::requests`].
pub const WRITE_STATE: u32 = 102;

/// The bootstrap-provider extension table.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PluginBootstrap {
    /// The table's version header.
    pub header: Header,
    /// Returns the plugin's bootstrap factory metadata as MessagePack.
    pub factories: Option<unsafe extern "C" fn(*mut c_void) -> Reply>,
    /// Describes a factory's bootstrap output: factory index and MessagePack
    /// configuration in, MessagePack `BootstrapOutputDescription` out.
    ///
    /// Pure: no I/O, clock or external state.
    pub describe: Option<unsafe extern "C" fn(*mut c_void, u32, BorrowedBytes) -> Reply>,
    /// Creates a provider from a factory index, a MessagePack creation request and
    /// the served source's progress (borrowed for the call); on success the out
    /// handle owns the provider.
    pub create: Option<
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            BorrowedBytes,
            *const SourceProgress,
            *mut BootstrapHandle,
        ) -> Status,
    >,
}

impl crate::Extension for PluginBootstrap {
    const NAME: &'static str = "bootstrap";
    fn is_well_formed(&self) -> bool {
        self.factories.is_some() && self.describe.is_some() && self.create.is_some()
    }
}

/// The Host's durable bootstrap state, borrowed only by PREPARE and SNAPSHOT.
///
/// The request carrier reuses the revocable
/// mailbox layout, not transaction semantics: only READ_STATE/WRITE_STATE exist.
/// Retention extends callback memory lifetime, never the host-state borrow.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootstrapState {
    /// The table's version header.
    pub header: Header,
    /// The encoded durability of the Host's bootstrap state.
    pub durability: BorrowedBytes,
    /// The request mailbox for [`READ_STATE`] and [`WRITE_STATE`].
    pub requests: crate::Transaction,
}

/// A producer-owned bootstrap provider: opaque state and its
/// [`BootstrapVtable`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootstrapHandle {
    /// Producer-owned state, passed to every function of `vtable`.
    pub state: *mut c_void,
    /// The producer's functions for `state`.
    pub vtable: *const BootstrapVtable,
}
impl BootstrapHandle {
    /// Returns a null handle, the value an out parameter holds until a call
    /// succeeds.
    pub const fn null() -> Self {
        Self {
            state: ptr::null_mut(),
            vtable: ptr::null(),
        }
    }
}

/// The functions of a [`BootstrapHandle`].
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootstrapVtable {
    /// The table's version header.
    pub header: Header,
    /// Releases the provider after STOP has completed.
    pub release: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Begins an operation (a code with its snapshot generation and, for PREPARE
    /// and SNAPSHOT, a borrowed [`BootstrapState`]); on success the out handle
    /// owns the operation.
    pub begin: Option<
        unsafe extern "C" fn(
            *mut c_void,
            u32,
            u64,
            *const BootstrapState,
            *mut OperationHandle,
        ) -> Status,
    >,
    /// Requests cancellation of a snapshot stream; thread-safe and
    /// nonblocking, and not proof of cleanup.
    ///
    /// Zero cancels the provider's active operation; a nonzero snapshot generation
    /// must match before cancellation can affect its stream.
    pub cancel_snapshot: Option<unsafe extern "C" fn(*mut c_void, u64) -> Status>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn bootstrap_extension_preserves_frozen_tables() {
        let pointer = size_of::<usize>();
        assert_eq!(size_of::<PluginBootstrap>(), 16 + 3 * pointer);
        assert_eq!(size_of::<BootstrapHandle>(), 2 * pointer);
        assert_eq!(size_of::<BootstrapVtable>(), 16 + 3 * pointer);
        assert_eq!(size_of::<crate::ComponentVtable>(), 16 + 5 * pointer);
        assert_eq!(size_of::<crate::Transaction>(), 16 + 4 * pointer);
        assert_eq!(crate::ABI_VERSION, "0.1.0");
        assert_eq!(crate::WIRE_VERSION, 1);
    }
}
